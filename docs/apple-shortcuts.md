# 在 iPad 用快捷指令选择设备并发送文件

打开 MaggotDrop，用 IAM 登录，在「我的设备」添加一个名为「iPad」的设备。复制刚显示的 Access Token（AK）。Windows 设备使用它自己的 AK，但查出的设备列表来自同一个 IAM 账号。[MaggotDrop 网站](https://maggot.shitpool.click)

## 1. 让快捷指令出现在共享表单

1. 在「快捷指令」新建「发送到 MaggotDrop」。在详情中打开「在共享表单中显示」，将输入类型设为「文件」。如果也要从「照片」分享，可同时勾选「图像」。
2. 从「快捷指令输入」用「从列表中获取项目」取第一个项目，并用「设定变量」保存为 `发送文件`。接口每次上传一个文件。使用时在「文件」App 选中单个文件再点「共享」。
3. 加一个「文本」操作，填入 iPad 的 AK，例如 `md_…`。把结果存为变量 `iPad AK`。如要共享这条快捷指令，请先清空自己的 AK。

[Apple 指南：快捷指令的输入类型](https://support.apple.com/guide/shortcuts/input-types-apd7644168e1/ios)

## 2. 查询设备并弹出选择框

1. 添加「获取 URL 内容」，URL 填 `https://maggot.shitpool.click/api/devices`，方法选 **GET**。在「标头」加一行，键为 `Authorization`，值为 `Bearer `（末尾一个空格）接魔法变量 `iPad AK`。
2. 用「获取词典值」从上一步响应获取键 `devices`。这是设备列表，每项含 `name` 和 `id`，其中也包括 Web。
3. 添加「对每一项重复」，输入选 `devices`。在循环内对「重复项目」分别执行两次「获取词典值」，键填 `name` 和 `id`。循环里的最后一个操作设为「文本」，第一行插入设备名称，第二行插入设备 ID。使用魔法变量选取两次「获取词典值」的结果。这样同名的设备也能凭 ID 区分。
4. 在循环外添加「从列表中选取」，输入选「重复结果」，提示填「选择接收设备」，关闭「选择多个」。这一动作运行时就会弹出设备列表。取消即可停止发送。
5. 对「选定项目」执行「分割文本」，分隔符选「新行」。用「从列表中获取项目」取最后一项，存为 `目标设备 ID`。

[Apple 指南：从列表中选取](https://support.apple.com/guide/shortcuts/use-list-actions-apd4dcacc115/ios)

## 3. 上传选中的文件

再添加一个「获取 URL 内容」，按照下表设置。

| 配置项 | 填写内容 |
| --- | --- |
| URL | `https://maggot.shitpool.click/api/files` |
| 方法 | **POST** |
| 标头 | `Authorization` → `Bearer ` + `iPad AK` |
| 请求体 | **表单（Form）** |
| 表单第一项 | 键 `target_device_id`，类型 **文本**，值选 `目标设备 ID` |
| 表单第二项 | 键 `file`，类型 **文件**，值选 `发送文件` |

让快捷指令自动生成表单的 `Content-Type` 和分隔符。上传成功返回 HTTP `201`，响应中有原文件名 `name`。可在上传之后用「获取词典值」取 `name`，有值时用「显示通知」提示已发送。选择 Windows 时，在线客户端收到后会自动下载。选择 Web 时，文件出现在网页的收发记录里。

[Apple 指南：获取 URL 内容和请求体](https://support.apple.com/en-lamr/guide/shortcuts/apd58d46713f/ios) · [Apple 指南：在 POST 请求中使用文件变量](https://support.apple.com/zh-cn/101583)

| 常见响应 | 处理方式 |
| --- | --- |
| `401` | 检查两个 HTTP 操作的标头是否为 `Bearer`、空格和 iPad 的设备 AK。 |
| `400` | 检查第二个 HTTP 操作的请求体是否为表单，且字段名和类型与上表相同。 |
| `404` | 重新获取设备列表，从当前账号的设备中选择目标。 |
