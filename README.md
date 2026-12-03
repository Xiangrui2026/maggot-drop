# MaggotDrop

通过 Maggot IAM 登录后，可为 Windows、iPad 等设备各自生成 Access Token（AK）。每个账号自动拥有一个名为 Web 的设备。文件只能发送给自己账号下的设备，接收设备会收到 WebSocket 通知。文件从上传完成起保留 1 小时。

## 构建和启动

使用 Rust 1.89 或更新版本。在 Windows 上还需要 Visual Studio C++ Build Tools 和 Windows SDK。

```powershell
cargo build --release --locked
$env:MAGGOTDROP_OIDC_ISSUER = 'https://iam.shitpool.click/identity/realms/maggot-iam'
$env:MAGGOTDROP_OIDC_CLIENT_ID = 'your-development-client'
$env:MAGGOTDROP_OIDC_CLIENT_SECRET = 'your-development-client-secret'
$env:MAGGOTDROP_WEB_ORIGIN = 'http://127.0.0.1:3000'
.\target\release\maggotdrop-server.exe
```

在 Keycloak 为开发环境登记保密客户端、授权码流程和 PKCE S256，回调地址填写 `http://127.0.0.1:3000/api/auth/callback`。然后打开管理页面，用 IAM 账号登录。[本机管理页面](http://127.0.0.1:3000/)

| 环境变量 | 默认值 | 用途 |
| --- | --- | --- |
| `MAGGOTDROP_BIND` | `127.0.0.1:3000` | 监听地址。需要局域网直连时可设置为 `0.0.0.0:3000`。 |
| `MAGGOTDROP_DATA_DIR` | `./data` | 保存文件和元数据的目录。重启后仍按原上传时间计算有效期。 |
| `MAGGOTDROP_MAX_UPLOAD_BYTES` | `17179869184` | 单文件最大字节数，默认 16 GiB。 |
| `MAGGOTDROP_OIDC_ISSUER` | 必填 | Maggot IAM 的 OIDC issuer。 |
| `MAGGOTDROP_OIDC_CLIENT_ID`、`MAGGOTDROP_OIDC_CLIENT_SECRET` | 必填 | 网站在 Keycloak 注册的客户端 ID 和密钥。 |
| `MAGGOTDROP_WEB_ORIGIN` | 必填 | 网页的访问源。回调地址为此值加 `/api/auth/callback`。 |

上传和下载均流式传输，文件读写使用 1 MiB 缓冲。上传成功后才可下载。跨不可信网络时，使用支持 WebSocket 升级和大文件上传的 HTTPS 反向代理，客户端的 `server_url` 填写对应的 HTTPS 地址。

## Docker 部署

在安装了 Docker Engine 和 Compose 插件的 Linux 主机上运行以下命令。

```sh
umask 077
cp -n .env.example .env
# 在 .env 中填写已登记的 OIDC 客户端配置
docker compose up -d --build
docker compose ps
```

容器以普通用户运行，上传文件保存在 Compose 的 `data` 卷中。重新构建或重启容器时会保留有效期内的文件。Compose 默认只映射服务器的 `127.0.0.1:3000`，可用 `MAGGOTDROP_HOST_PORT` 修改主机端口。

使用 HTTPS 反向代理时，让代理转发到服务端，保留 WebSocket 升级，并允许流式传输大文件。网页会话 Cookie 在 HTTPS 上自动启用 Secure。

生产主机上的 `maggotdrop-ingress.service` 会在 Caddy 容器重新创建时恢复域名路由。首次接入 IAM 时，在生产主机以 root 执行 `bash deploy/configure-maggot-iam.sh`，然后让 CI/CD 部署。旧共享 KEY 在新版本生效后停用。升级前的文件按原上传时间清理。[生产网站](https://maggot.shitpool.click) · [IAM 配置脚本](deploy/configure-maggot-iam.sh)

## CI/CD

GitHub Actions 会检查发往 `main` 的拉取请求及推送。Linux 作业检查格式、lint 和测试，Windows 作业构建客户端并上传 `maggotdrop-windows` 构建产物，Docker 作业验证设备认证、定向上传和下载权限。

`main` 的提交通过检查后，部署作业会把已通过 Docker 测试的镜像传到生产服务器。GitHub 的 `production` 环境使用 `DEPLOY_HOST`、`DEPLOY_KNOWN_HOSTS` 和 `DEPLOY_SSH_KEY`。服务器将部署脚本安装为 `/usr/local/sbin/maggotdrop-deploy`，并作为专用 SSH 公钥的强制命令。脚本核对镜像中的提交标识，切换容器并等待健康检查。切换失败时会恢复上一版本的镜像和代码，上传文件保存在原数据卷中。也可从 GitHub Actions 页面手动运行 `main` 的流水线。[部署脚本](deploy/deploy-on-host.sh)

## Windows 客户端

在网站「我的设备」中添加 Windows，立即复制生成的 AK。将客户端配置模板复制到 EXE 所在目录并命名为 `client.json`，把 AK 填入原来的 `key` 字段。[客户端配置模板](client/client.example.json)

```json
{
  "server_url": "https://maggot.shitpool.click",
  "key": "填入 Windows 设备的 Access Token"
}
```

双击 `target\release\maggotdrop-client.exe`。默认下载位置为 `%LOCALAPPDATA%\MaggotDrop\Downloads`，可用配置中的 `download_dir` 修改。相对路径从配置文件所在目录解析。也可以将配置文件路径作为程序的第一个参数。

客户端只从启动连接后的新上传开始接收。运行期间断线后会自动重连并补收事件。下载完成后，点击右下角弹窗的「复制文件」，再在资源管理器中按 Ctrl+V 粘贴。多个文件会依次显示，当前弹窗会保留到复制成功或手动关闭。也可右键托盘图标，选择「复制最近接收的文件」。下载和连接错误记录在下载目录的 `client.log`。

## iPad 快捷指令

为 iPad 单独添加设备。快捷指令从共享表单接收文件，查询设备列表，再用弹出的列表选择接收方。[逐步搭建指南](docs/apple-shortcuts.md)

## API

设备通过 `Authorization: Bearer <设备 AK>` 调用 API 和 WebSocket。发送方取自 AK 所属设备。网页登录后以 Web 设备身份操作。

| 方法 | 路径 | 行为 |
| --- | --- | --- |
| GET | `/api/devices` | 返回当前账号的 `{"devices":[{"id":"…","name":"Web","is_web":true}, …]}`。 |
| POST | `/api/files` | 接收 `multipart/form-data`，包含文本字段 `target_device_id` 和文件字段 `file`。成功返回 `201` 和文件元数据。 |
| GET | `/api/files` | 由新到旧列出当前设备发出和收到的有效文件，每页最多 100 条。用响应中的 `next_before` 作为下一页的 `?before=`。 |
| GET | `/api/files/{id}` | 接收设备可下载该文件。 |
| WebSocket | `/api/events` | 首条消息为 `{"type":"ready","after":N}`。只有接收设备会收到对应的 `file_uploaded` 事件。 |

```powershell
curl.exe -H "Authorization: Bearer $env:MAGGOTDROP_DEVICE_AK" https://maggot.shitpool.click/api/devices
curl.exe -H "Authorization: Bearer $env:MAGGOTDROP_DEVICE_AK" -F "target_device_id=$env:TARGET_DEVICE_ID" -F "file=@example.zip" https://maggot.shitpool.click/api/files
```

文件元数据含 `id`、`sequence`、`name`、`size`、`uploaded_at`、`download_url`、`sender_device_id` 和 `target_device_id`。下载链接是相对于服务根地址的路径。WebSocket 重连时可附加 `?after=<已处理的 sequence>`，服务端按顺序补发接收设备尚在有效期内的事件。
