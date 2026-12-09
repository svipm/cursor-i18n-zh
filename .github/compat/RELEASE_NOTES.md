此兼容包已在隔离的 Windows Runner 中使用对应 Cursor 官方签名安装包完成验证。

发布清单记录了本机要求的 Cursor 版本和 product commit、汉化引擎版本、简繁中文状态、校验时间、Microsoft `vscode-loc` 来源与发布资源 SHA256。

Windows 工作台可按本机 Cursor 构建检查、下载、验证并激活匹配的汉化引擎。激活引擎不会修改 Cursor 文件。预检和汉化安装仍通过各自的显式操作执行，安装之前必须通过当前版本完整备份检查。

本 Release 使用独立的 `cursor-compat-v…` 标签和 prerelease 通道。工作台自身仍使用 `v…` 正式 Release。
