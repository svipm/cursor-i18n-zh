'use strict';

// 在 Cursor 账号设置页内嵌原生"套餐与用量"入口.
//
// Cursor 3.15 及更早的工作台是 SolidJS, 用量页是页面级组件, 直接作为账号页的兄弟节点插入.
// Cursor 3.16 起工作台迁移到 React (React Compiler 产物), 账号页改为 entries 列表容器,
// 用量改为独立组件, 因此改为向该列表的 children 数组追加一个渲染原生用量组件的条目.
// 两种结构同时保留: 旧锚点存在时走旧逻辑, 否则按 React 结构处理.

const { tokenizer } = require('acorn');

const INJECTION_MARKER = 'i18nAccountUsage:!0';
// `${` 是模板字符串插值的开括号, acorn 会把它作为独立 token 抛出,
// 插值内部的花括号闭合也必须计入配对, 否则函数体扫描会提前错配.
const MATCHING = { '(': ')', '[': ']', '{': '}', '${': '}' };
const TOKEN_OPTS = { ecmaVersion: 'latest', sourceType: 'module', allowHashBang: true };

// 旧 SolidJS 结构 (Cursor <= 3.15).
const LEGACY_ACCOUNT_ANCHOR = 'label:"Cursor Account",description:"Manage your account and billing"';
const LEGACY_PLAN_USAGE_ANCHOR = '[SettingsPlanUsageTab] Failed to fetch hard limit';

// React 结构 (Cursor >= 3.16).
// 3.16-3.23: 账号条目直接写在 children 数组里, 描述紧跟列表开头.
// 3.24 起: 条目先赋值给 memo 变量, 列表改为引用变量 (children:[y,T,E]), 列表出现在描述之后.
// 因此定位方式改为: 先找账号列表锚点, 再用同一函数体内的账号条目描述确认身份;
// 设置项注册表里也有同样的描述文本, 但它所在函数没有该列表, 因此不会被选中.
const REACT_ACCOUNT_DESCRIPTION = 'description:"Manage your account and billing"';
const REACT_ACCOUNT_LIST = 'accessibleLabel:"Account",children:[';
// 用量组件锚点按特异性排序: 优先用带日志前缀的精确锚点, 找不到再退回通用文案,
// 避免把更早出现的无关 "Failed to fetch hard limit" 日志误当成用量组件.
const REACT_PLAN_USAGE_ANCHORS = [
  '[PlanUsageConfig] Failed to fetch hard limit',
  'Failed to fetch hard limit',
];
// 用量组件渲染的页面标题, 用来确认绑定的确实是该组件而不是恰好包含锚点的其它函数.
const REACT_PLAN_USAGE_TITLE = 'title:"Plan & Usage"';
// 账号条目用的元素工厂与命名空间 (随压缩产物变化, 因此从产物里推导).
const REACT_ACCOUNT_ENTRY_RE = /([A-Za-z_$][\w$]*)\(([A-Za-z_$][\w$]*)\.Entry,\{description:"Manage your account and billing"/;
const DIAGNOSTIC_STRINGS = new Map([
  ['Manage your account and billing', 'account-description'],
  ['Plan & Usage', 'plan-usage-title'],
  ['[PlanUsageConfig] Failed to fetch hard limit', 'plan-usage-log'],
]);

// 旧结构使用的严格匹配: 要求参数列表后紧跟函数体, 保持既有行为不变.
function legacyFunctionBefore(text, index) {
  const re = /function\s+([A-Za-z_$][\w$]*)\s*\([^)]*\)\{/g;
  let found = null;
  let match;
  while ((match = re.exec(text)) && match.index < index) {
    found = { name: match[1], index: match.index };
  }
  return found;
}

// 从 index 向前回溯最近的具名函数声明.
// 锚点所在的函数通常就在附近几 KB 内, 而工作台 bundle 可达 40MB;
// 从文件头正则扫描是 O(锚点位置), 向前回溯只需 O(锚点到函数起点的距离).
const FUNCTION_DECL_RE = /^function\s+([A-Za-z_$][\w$]*)\s*\(/;

function functionBefore(text, index) {
  let cursor = Math.min(index - 1, text.length - 1);
  while (cursor >= 0) {
    const at = text.lastIndexOf('function', cursor);
    if (at < 0) return null;
    const match = FUNCTION_DECL_RE.exec(text.slice(at, at + 256));
    if (match) return { name: match[1], index: at };
    cursor = at - 1;
  }
  return null;
}

// 用 acorn 分词扫描 fnStart 处的具名函数, 跳过参数列表后只跟踪函数体.
// 返回函数体结束位置, 以及 target(某个开括号) 在函数体内的配对位置.
// 注意: 必须先跳过参数列表, 否则参数括号会先入栈出栈, 导致误判函数已结束.
function scanFunctionBody(text, fnStart, target) {
  const tokens = tokenizer(text.slice(fnStart), TOKEN_OPTS);
  const stack = [];
  let paramDepth = 0;
  let sawParams = false;
  let bodyStarted = false;
  let depth = 0;
  let token;
  while ((token = tokens.getToken()).type.label !== 'eof') {
    const label = token.type.label;
    if (!bodyStarted) {
      if (label === '(') { paramDepth++; sawParams = true; } else if (label === ')') paramDepth--;
      else if (label === '{' && sawParams && paramDepth === 0) {
        bodyStarted = true;
        depth = 1;
        stack.push({ label, pos: fnStart + token.start });
      }
      continue;
    }
    const pos = fnStart + token.start;
    if (label === '(' || label === '[' || label === '{' || label === '${') {
      depth++;
      stack.push({ label, pos });
      continue;
    }
    if (label === ')' || label === ']' || label === '}') {
      const top = stack.pop();
      if (!top || MATCHING[top.label] !== label) return { bodyEnd: -1, close: -1 };
      depth--;
      if (target >= 0 && top.pos === target) return { bodyEnd: -1, close: pos };
      if (depth === 0) return { bodyEnd: fnStart + token.end, close: -1 };
    }
  }
  return { bodyEnd: -1, close: -1 };
}

// 包含 index 的具名函数; 逐个候选校验锚点确实落在其函数体内.
function enclosingFunction(text, index) {
  let candidate = functionBefore(text, index);
  for (let guard = 0; candidate && guard < 8; guard++) {
    const body = scanFunctionBody(text, candidate.index, -1);
    if (body.bodyEnd > index) {
      return { name: candidate.name, index: candidate.index, end: body.bodyEnd };
    }
    candidate = functionBefore(text, candidate.index - 1);
  }
  return null;
}

function lastMatch(re, text) {
  let found = null;
  let match;
  while ((match = re.exec(text))) found = match;
  return found;
}

// Cursor <= 3.15: 把原生用量组件作为账号页的兄弟节点插入.
function embedLegacyAccountUsage(text) {
  const accountIndex = text.indexOf(LEGACY_ACCOUNT_ANCHOR);
  const planUsageIndex = text.indexOf(LEGACY_PLAN_USAGE_ANCHOR);
  if (accountIndex < 0 || planUsageIndex < 0) {
    return { text, injected: false, reason: 'anchors-missing' };
  }

  const generalFunction = legacyFunctionBefore(text, accountIndex);
  const planUsageFunction = legacyFunctionBefore(text, planUsageIndex);
  if (!generalFunction || !planUsageFunction) {
    return { text, injected: false, reason: 'functions-missing' };
  }

  const generalHead = text.slice(generalFunction.index, accountIndex);
  const signedIn = generalHead.match(/\{signedIn:([A-Za-z_$][\w$]*),membershipType:/)?.[1];
  const factory = lastMatch(/return\[([A-Za-z_$][\w$]*)\(/g, generalHead)?.[1];
  if (!signedIn || !factory) {
    return { text, injected: false, reason: 'general-symbols-missing' };
  }

  const accountWindow = text.slice(Math.max(generalFunction.index, accountIndex - 5000), accountIndex + 5000);
  const show = accountWindow.match(new RegExp(
    `${factory}\\(([A-Za-z_$][\\w$]*),\\{get when\\(\\)\\{return ${signedIn}\\(\\)\\}`,
  ))?.[1];
  if (!show) return { text, injected: false, reason: 'conditional-symbol-missing' };

  const preferencesIndex = text.indexOf('title:"Preferences"', accountIndex);
  if (preferencesIndex < 0 || preferencesIndex > planUsageIndex) {
    return { text, injected: false, reason: 'preferences-anchor-missing' };
  }

  const insertionIndex = text.lastIndexOf(`${factory}(${show},{when:`, preferencesIndex);
  if (insertionIndex < generalFunction.index) {
    return { text, injected: false, reason: 'insertion-point-missing' };
  }

  const addition = `${factory}(${show},{get when(){return ${signedIn}()},get children(){return ${factory}(${planUsageFunction.name},{${INJECTION_MARKER}})}}),`;
  return {
    text: text.slice(0, insertionIndex) + addition + text.slice(insertionIndex),
    injected: true,
    reason: null,
  };
}

// Cursor >= 3.16: 向账号页 entries 列表追加一个渲染原生用量组件的条目.
function embedReactAccountUsage(text) {
  // 定位账号页: 逐个候选列表锚点, 要求其所在函数体内含有账号条目描述.
  // 设置项注册表也含同一描述文本, 但没有该列表锚点, 因此不会被选中.
  // 3.24 起条目先赋值给变量、列表再引用变量 (children:[y,T,E]), 描述与列表的先后顺序不再固定,
  // 因此不能沿用"描述前 N 字符内必须是列表开头"的邻近假设.
  let accountFunction = null;
  let listIndex = -1;
  let descriptionIndex = -1;
  let cursor = -1;
  while ((cursor = text.indexOf(REACT_ACCOUNT_LIST, cursor + 1)) >= 0) {
    const candidate = enclosingFunction(text, cursor);
    if (!candidate) continue;
    const descRel = text.slice(candidate.index, candidate.end).indexOf(REACT_ACCOUNT_DESCRIPTION);
    if (descRel < 0) continue;
    accountFunction = candidate;
    listIndex = cursor;
    descriptionIndex = candidate.index + descRel;
    break;
  }
  if (!accountFunction) return { text, injected: false, reason: 'react-account-anchor-missing' };

  const openIndex = listIndex + REACT_ACCOUNT_LIST.length - 1;
  const closeIndex = scanFunctionBody(text, accountFunction.index, openIndex).close;
  if (closeIndex < 0) return { text, injected: false, reason: 'react-account-list-unbalanced' };

  const entryFactory = REACT_ACCOUNT_ENTRY_RE.exec(
    text.slice(accountFunction.index, descriptionIndex + 120),
  )?.[1];
  if (!entryFactory) return { text, injected: false, reason: 'react-entry-factory-missing' };

  // 按特异性依次尝试用量组件锚点; 绑定后校验组件身份, 防止接到无关函数或账号页自身.
  let planUsageFunction = null;
  let sawPlanUsageSignal = false;
  for (const signal of REACT_PLAN_USAGE_ANCHORS) {
    const signalIndex = text.indexOf(signal);
    if (signalIndex < 0) continue;
    sawPlanUsageSignal = true;
    const candidate = enclosingFunction(text, signalIndex);
    if (!candidate || candidate.index === accountFunction.index) continue;
    if (!text.slice(candidate.index, candidate.end).includes(REACT_PLAN_USAGE_TITLE)) continue;
    planUsageFunction = candidate;
    break;
  }
  if (!planUsageFunction) {
    return {
      text,
      injected: false,
      reason: sawPlanUsageSignal ? 'react-plan-usage-function-missing' : 'react-plan-usage-anchor-missing',
    };
  }

  const addition = `,${entryFactory}(${planUsageFunction.name},{${INJECTION_MARKER}})`;
  return {
    text: text.slice(0, closeIndex) + addition + text.slice(closeIndex),
    injected: true,
    reason: null,
  };
}

function embedAccountUsage(text) {
  if (text.includes(INJECTION_MARKER)) {
    return { text, injected: false, reason: 'already-present' };
  }
  if (text.includes(LEGACY_ACCOUNT_ANCHOR) && text.includes(LEGACY_PLAN_USAGE_ANCHOR)) {
    return embedLegacyAccountUsage(text);
  }
  return embedReactAccountUsage(text);
}

function accountUsageSignals(text) {
  const accountFunctions = [];
  const tokenContexts = {};
  const activeContexts = [];
  const previousTokens = [];
  const tokens = tokenizer(text, TOKEN_OPTS);
  let token;
  while ((token = tokens.getToken()).type.label !== 'eof') {
    const label = token.type.label;
    const name = label === 'name' ? `name:${token.value}` : label;
    for (const context of activeContexts) {
      context.tokens.push(name);
      context.remaining--;
    }
    for (let index = activeContexts.length - 1; index >= 0; index--) {
      if (activeContexts[index].remaining === 0) activeContexts.splice(index, 1);
    }

    let marker = label === 'string' ? DIAGNOSTIC_STRINGS.get(String(token.value)) : null;
    if (!marker && label === 'string' && token.value === 'Account'
      && previousTokens.at(-2) === 'name:accessibleLabel' && previousTokens.at(-1) === ':') {
      marker = 'account-list-label';
    }
    if (marker && (tokenContexts[marker] || []).length < 4) {
      const context = { tokens: [...previousTokens.slice(-160), `marker:${marker}`], remaining: 160 };
      if (!tokenContexts[marker]) tokenContexts[marker] = [];
      tokenContexts[marker].push(context.tokens);
      activeContexts.push(context);
    }

    previousTokens.push(name);
    if (previousTokens.length > 18) previousTokens.shift();
  }

  let cursor = -1;
  while ((cursor = text.indexOf(REACT_ACCOUNT_DESCRIPTION, cursor + 1)) >= 0) {
    const candidate = enclosingFunction(text, cursor);
    if (!candidate || accountFunctions.some((item) => item.index === candidate.index)) continue;
    const body = text.slice(candidate.index, candidate.end);
    accountFunctions.push({
      hasAccountList: body.includes(REACT_ACCOUNT_LIST),
      hasAccessibleLabel: body.includes('accessibleLabel:'),
      hasAccountEntry: /\.Entry\s*,\{description:/.test(body),
      hasAccountLabel: /label:"[^"]*Account[^"]*"/.test(body),
      hasPlanUsageEntry: /(?:Plan|Usage)\s*Entry/.test(body),
      hasSettingsHeading: /(?:title|label):"Account(?: settings)?"/i.test(body),
    });
  }
  return {
    legacyAccount: text.includes(LEGACY_ACCOUNT_ANCHOR),
    legacyPlanUsage: text.includes(LEGACY_PLAN_USAGE_ANCHOR),
    reactAccountDescription: text.includes(REACT_ACCOUNT_DESCRIPTION),
    reactAccountList: text.includes(REACT_ACCOUNT_LIST),
    accountFunctions,
    tokenContexts,
    reactPlanUsageLog: REACT_PLAN_USAGE_ANCHORS.some((anchor) => text.includes(anchor)),
    reactPlanUsageTitle: text.includes(REACT_PLAN_USAGE_TITLE),
  };
}

module.exports = { accountUsageSignals, embedAccountUsage, INJECTION_MARKER };
