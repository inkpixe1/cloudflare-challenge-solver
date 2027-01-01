# Cloudflare Challenge Solver API

为 [proofofbots/cloudflare-challenge-solver](https://github.com/proofofbots/cloudflare-challenge-solver) 提供与参考项目 [kyuphoenix/cloudflare-solver](https://github.com/kyuphoenix/cloudflare-solver) 相同风格的异步 HTTP API，以及独立 Docker 交付。

上游以 Git submodule 固定提交，包装层只调用 cf-solve 的 JSON CLI；两个 Rust 项目独立编译、独立锁依赖。上游源码没有本地补丁。

~~~text
HTTP API → 有界任务调度 → SolverProvider → cf-solve 子进程
                                      → 可选旧服务 HTTP 后端
~~~

## 能力与兼容范围

| 端点 | 功能 | 后端 |
| --- | --- | --- |
| GET/POST /turnstile | 提交 Turnstile token 任务 | 固定版本上游 CLI |
| GET/POST /cf_clearance | 提交整页挑战任务 | 固定版本上游 CLI |
| GET/POST /recaptcha_v3 | 提交经典版 reCAPTCHA v3 任务 | 可选 legacy-http |
| GET/POST /recaptcha_enterprise_v3 | 提交 Enterprise v3 任务 | 可选 legacy-http |
| GET/POST /result | 轮询本服务的 taskId | 本服务内存任务表 |
| GET/POST /health | 公开健康与容量信息 | 本服务 |
| GET/POST /ready | 公开就绪检查；未就绪返回 503 | 缓存的 provider/出口状态 |
| GET/POST /version、/capabilities | 双版本信息、实际配置能力 | 需要与业务接口相同的鉴权 |

core 镜像直接提供 Cloudflare 两类任务。上游当前没有对应的 reCAPTCHA v3 求解接口；需要完整端点能力时使用 compose.compat.yaml 接入已有参考服务。未配置后端时，两个 reCAPTCHA 路径仍接收有效任务，任务明确失败为“未配置 provider”，不会返回空 token 假装成功。

现有客户端可继续使用 taskId → /result、errorId/errorCode/errorDescription，以及 userAgent/user_agent 两种 UA 字段。详细请求和响应见 [API 文档](docs/api.md)。

上游仅导出原始目标主机的 cookies，跨域跳转及完整浏览器 cookie jar 的行为与参考服务存在边界差异。对依赖这些行为的部署，可以预先配置 CLOUDFLARE_PROVIDER=legacy-http。不会在任务失败后自动换后端或出口。

## 部署

构建只能在本服务器之外进行。本项目的 Compose 文件只有 image，没有 build；容器启动不会安装依赖、拉取源码或编译。

1. 从 [GitHub Releases](https://github.com/inkpixe1/cloudflare-challenge-solver/releases) 下载 deployment.tar.gz，或获取仓库中的 Compose 和环境模板。正式镜像由推送 v* tag 自动发布。
2. 复制 .env.example 为 .env，设置 API_KEY。仓库模板默认使用 latest；Release 部署包固定对应版本，生产环境可进一步固定 digest。
3. 在部署机拉取并启动：

~~~sh
cp .env.example .env
# 编辑 .env，填入实际已发布镜像及密钥
docker compose pull
docker compose up -d
~~~

latest 指向最高已完成发布的稳定版，排除预发布和草稿。拉取并重建容器才会更新运行服务。版本说明见 [GitHub Releases](https://github.com/inkpixe1/cloudflare-challenge-solver/releases)，历史记录见 [CHANGELOG](CHANGELOG.md)。Release 的离线镜像归档使用正式版本标签，下载后可直接导入：

~~~sh
gzip -dc solver-amd64.tar.gz | docker load
# .env 设置 SOLVER_IMAGE 为同一 Release 的版本镜像后执行 docker compose up -d
~~~

core 使用非 root 用户、只读文件系统和临时 /tmp；不需要 Chrome、Xvfb 或额外 /dev/shm。默认并发为 2，需要根据实际峰值内存调整。

### 补齐 reCAPTCHA v3

在 .env 设置 LEGACY_IMAGE 为包含两个 v3 端点的参考服务固定镜像，并设置独立 LEGACY_API_KEY，然后：

~~~sh
docker compose -f compose.yaml -f compose.compat.yaml pull
docker compose -f compose.yaml -f compose.compat.yaml up -d
~~~

旧服务不映射宿主机端口；调用者 key 与后端 key 分离，外部 taskId 也不会暴露后端 taskId。后台就绪检查会验证两个 v3 路径和后端凭据，未就绪时 /ready 返回 503。

### 可选 WARP 出口

WARP 代理由用户自行部署和维护。在 .env 中选择 WARP=0（默认关闭）或 WARP=1；启用时必须同时填写 WARP_PROXY_URL，例如：

~~~dotenv
WARP=1
WARP_PROXY_URL=http://warp-proxy.example:8080
~~~

地址必须从 solver 容器内可达；容器中的 127.0.0.1 指容器自身。配置完成后使用普通 compose.yaml 启动，reCAPTCHA 仍可叠加 compose.compat.yaml。

WARP=1 时，地址缺失、为空或非法会拒绝启动；代理不可用或 Cloudflare trace 未报告有效 IP 与 warp=on/plus 时，/ready 返回 503，并拒绝没有自带 proxy 的任务。WARP=0 时忽略 WARP_PROXY_URL。出口选择顺序是请求 proxy → 已启用的 WARP_PROXY_URL → DEFAULT_PROXY → 直连；启用的 WARP 出口不可用时不会退回默认代理或直连。

本项目仅接入用户提供的代理，不构建 WARP 镜像，不创建代理容器、注册账号或管理隧道状态。实际 WARP 出口需要在部署网络中验证。

## 调用示例

~~~sh
curl -X POST http://localhost:3000/turnstile \
  -H 'X-API-Key: your-key' -H 'Content-Type: application/json' \
  -d '{"url":"https://example.com/","sitekey":"your-sitekey","timeout":60}'
# {"errorId":0,"taskId":"..."}

curl 'http://localhost:3000/result?id=TASK_ID' -H 'X-API-Key: your-key'
# {"errorId":0,"status":"processing"}
# {"errorId":0,"status":"ready","solution":{"token":"..."},"elapsed_time":4.23}
~~~

cf_clearance 任务使用 /cf_clearance，仅 url 必填；客户端重放返回的 cookie 时，应使用相同出口与返回的 UA。token 不会跨任务缓存或重用。

## 配置

| 变量 | 默认值 | 说明 |
| --- | --- | --- |
| API_KEY | 空 | 逗号分隔多个 key；空则开放接口 |
| PORT / BIND_ADDRESS | 3000 / 0.0.0.0 | 容器内监听地址；Compose 固定容器端口 3000 |
| SOLVER_WORKERS | 2 | 所有 provider 的全局执行并发 |
| MAX_QUEUE / MAX_TASKS | 32 / 10000 | 待运行任务及任务表上限 |
| timeOut | 29000 | 默认执行预算，毫秒 |
| QUEUE_TIMEOUT_MS | 20000 | 接受任务到开始执行的预算，含代理预检等待 |
| TASK_TTL_SECONDS | 600 | 自提交起保留时长；不从完成时间起算 |
| PROXY_PROBE_TIMEOUT_MS | 5000 | 请求指定代理的单次探活预算 |
| SHUTDOWN_GRACE_SECONDS | 30 | 停止接收后给运行任务的排空时间 |
| CF_HEAP_MB / CF_NET_THREADS | 512 / 2 | 上游进程配置；heap 上限不等于进程总内存 |
| ENGINE_STDOUT_LIMIT_BYTES | 33554432 | 上游 JSON 输出总上限；归一化结果另限 64 KiB |
| DEFAULT_PROXY | 空 | 未指定请求代理且未启用 WARP 时使用 |
| WARP | 0 | 0 关闭、1 启用用户提供的 WARP 代理 |
| WARP_PROXY_URL | 空 | WARP=1 时必填，由用户自行提供；WARP=0 时忽略 |
| LEGACY_API_URL / LEGACY_API_KEY | 空 | 可选参考后端及独立凭据 |
| LEGACY_WORKERS | 同全局并发 | 后端运行名额上限 |
| CLOUDFLARE_PROVIDER | proofofbots-cli | 可显式改为 legacy-http |
| ENGINE_BIN | /app/bin/cf-solve | 引擎绝对路径；不能由 HTTP 请求覆盖 |
| ENGINE_METADATA | 镜像内 /app/engine.json | 镜像固定，启动时校验引擎文件哈希 |

显式使用旧 MAX_BROWSERS/BROWSERS、TABS 时，将其乘积作为并发兼容别名；SOLVER_WORKERS 优先。HEADLESS、CHROME_BIN 等浏览器设置仅对旧服务有意义。完整迁移与运行限制见 [运维文档](docs/operations.md)。

## 日志

默认输出带时间戳的 JSON 日志。任务请求到达时立即打印 request_received；成功接收后依次记录 task_queued、task_started、task_completed，失败记录 task_failed。按 request_id 与 task_id 可关联并发任务，日志包含任务类型、目标 origin（协议、域名和端口）、provider、代理来源、队列占用及排队/执行耗时。HTTP 响应的 X-Request-ID 可用于定位对应请求。

~~~sh
docker compose logs -f --tail=100 solver
~~~

鉴权、参数或容量拒绝使用 WARN；健康检查、结果轮询和进程细节使用 DEBUG。排障时在 .env 设置 RUST_LOG=solver_api=debug,provider_proofofbots=debug,provider_legacy_http=debug，再重建服务容器。日志不输出 API key、token、cookie 值、sitekey、action/cdata、完整 URL 或代理凭据。事件与字段说明见 [运维日志说明](docs/operations.md#日志与排障)。

## 更新上游

主仓库的 submodule gitlink 是唯一源码版本锁。日常更新：

~~~sh
bash scripts/update-upstream.sh v1.2.0
git diff --cached --submodule=log
# 使用实际的新版本；同一版本不会产生更新
git commit -m 'chore(upstream): update pinned solver version'
git push
~~~

该脚本只检查 Git 状态、fetch 和更新引用，不构建。定时 upstream-check 工作流也可自动提出候选 PR，并显式运行远程验证，避免依赖机器人提交是否触发另一个工作流。上游源码变化由对应 provider 和契约样本吸收，HTTP DTO 保持独立。

克隆开发仓库需带子模块：

~~~sh
git clone --recurse-submodules git@github.com:inkpixe1/cloudflare-challenge-solver.git
# 已克隆的目录：git submodule update --init --recursive
~~~

## 验证与版本

verify 工作流在云端原生 amd64/arm64 runner 执行编译、API/任务/适配器测试、Clippy 和格式检查。image 工作流独立编译上游 CLI，测试动态库、引擎哈希、非 root 只读运行、健康检查和本地受控 HTTP 目标，再导出镜像归档。

这些检查不代表已验证真实验证码通过率。真实 Turnstile token 的服务端校验、整页挑战重放、代理完整矩阵、WARP 出口和实际业务跨域场景，需要在自有或授权环境另行验证。

发布镜像同时记录 tag 版本、wrapper revision 与 engine revision，可从 /version 和 OCI labels 查询。版本在构建时固定，上游引擎的版本独立维护。回滚切换上一个已验证镜像 digest；容器不会跟随上游 main 自动变化。

发版只需在已合并 main 的提交上创建并推送 vX.Y.Z 或预发布 tag，云端自动完成验证、镜像发布、Release 附件和 latest 同步，无需修改多处版本号。具体流程与失败恢复见 [发布说明](docs/releasing.md)。

架构边界和取舍见 [详细设计](docs/integration-design.md)。上游及包装层许可证随镜像一并保留。
