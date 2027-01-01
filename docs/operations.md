# 运行、升级与验证

## 交付与构建约束

本服务器禁止任何直接或间接构建。不要在这里运行 cargo build/test/clippy、Docker build、依赖安装或可能触发构建的开发命令。本仓库的测试和镜像构建由 GitHub 托管的外部 runner 执行；自托管 runner 若仍位于本服务器也不允许使用。

本机可做 Git 操作、读取源文件、静态审查和取回远程日志/源码 artifact。scripts/check-source.py、scripts/update-upstream.sh 只处理配置或 Git，不安装或构建。scripts/image-smoke.py 会运行容器，只用于外部 CI 的镜像验证。

## 工作流

verify 原生验证 amd64、arm64 上的 API、任务、进程及旧后端契约，并检查发布选择、附件恢复及工作流语法。image 独立构建两个 Cargo 项目，执行容器验证，并生成各架构的 solver-image artifact，保留 30 天。普通构建归档使用 solver-ci:<arch>，正式发布归档使用对应版本的主服务镜像。

普通分支及手动 image 构建只验证和保存归档。唯一新版本发布入口是推送 v* tag，由 release 工作流校验 tag 与 main 关系、复用 image 验证，再发布 GHCR 多架构镜像和 GitHub Release。正式版本成功后调用 latest 工作流，按 SemVer 同步最高已发布稳定版；预发布不触碰 latest。详见 [发布与恢复](releasing.md)。

upstream-check 需要仓库允许工作流创建 PR。可以配置 UPSTREAM_UPDATE_TOKEN；未配置时使用 GITHUB_TOKEN。机器人提 PR 后的验证由同一工作流显式调用，不依赖 push/PR 事件是否会被 GitHub 再触发。任何更新都不会自动合并或修改运行容器。

上游源码版本以主仓库 gitlink 为准，engine.json 只是构建产物。包装层正式版本取自 tag，并在构建时注入；Cargo 包版本用于内部依赖元数据。镜像记录完整 wrapper revision、engine revision、平台、适配器契约和二进制 SHA-256；/version 与 OCI labels 可用于排障。Release 的 release-manifest.json 记录实际发布的多架构和单架构 digest。

## 日志与排障

日志使用单行 JSON，包含 timestamp、level、target 和 fields。fields.event 是固定事件名；当前任务上下文位于 span，请求与任务的完整关联链位于 spans。每个 HTTP 请求生成独立 request_id，并通过 X-Request-ID 响应头返回；后台任务保留提交请求的上下文，不会因异步执行或并发而串到其他请求。

| 事件 | 默认级别 | 内容 |
| --- | --- | --- |
| service_starting / service_listening | INFO | 版本、监听地址、并发、队列上限、超时、鉴权和出口是否启用 |
| request_received | 任务端点 INFO，其他 DEBUG | 请求已到达、request_id、固定路由和方法 |
| task_queued | INFO | task_id、任务类型、目标 origin、provider、proxy_source、执行预算及容量快照 |
| task_started | INFO | 获得执行名额、queue_ms、正在执行和可用名额 |
| task_completed | INFO | queue_ms、execution_ms、total_ms、provider_elapsed_ms、是否有 token 及 cookie 数量 |
| task_failed | WARN | 同一任务的耗时、phase、错误类别、兼容错误码及固定错误描述 |
| request_rejected / task_rejected | WARN | 鉴权/参数错误，或 queue_full、task_store_full、shutting_down |
| provider_readiness / warp_readiness | 就绪 INFO，不可用 WARN | 首次检查和状态变化；稳定状态不每五秒重复打印 |
| result_polled / result_not_found / tasks_expired | DEBUG | 结果查询、过期记录清理；不重复打印任务完成日志 |
| proxy_probe_started / proxy_probe_completed | DEBUG | 请求指定代理的预检过程 |
| engine_started / engine_reaped / task_resources_released | DEBUG | 子进程 PID、回收和执行名额释放 |
| backend_task_draining / backend_quarantined | WARN / ERROR | 旧服务超时后的排空及隔离 |
| service_stopping / service_drained | INFO | 停止接收、当前任务量和排空完成；超时取消使用 WARN |

queue_ms 包含等待代理预检和执行名额的时间；execution_ms 是本服务观察到的执行时长，total_ms 从任务接收起算。provider_elapsed_ms 来自引擎报告，可能与本服务计时不同。失败的 phase=admission 表示尚未执行（例如队列超时、代理不可用或能力未配置），phase=execution 表示执行阶段失败。容量数值是打印时的快照，不是累计计数。proxy_source 只记录 request、warp、default 或 direct，不记录代理地址。

默认 RUST_LOG 为 warn,solver_api=info,provider_proofofbots=info,provider_legacy_http=info，包含适配器的故障日志。需要详细排障时设置：

~~~dotenv
RUST_LOG=solver_api=debug,provider_proofofbots=debug,provider_legacy_http=debug
~~~

通过 docker compose up -d 重建服务容器后生效，再使用 docker compose logs -f --tail=100 solver 查看。健康检查和结果轮询只在 DEBUG 输出；未知路由和无效任务 ID 不记录其原始文本。目标仅记录协议、域名和端口，去掉 URL 凭据、路径、query、fragment，并限制到 256 字节；sitekey、action/cdata、API key、token、cookie 值、代理凭据及上游 stdout/stderr 均不写入日志。

日志行为参考 [Rust 分支的任务日志](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/src/tasks.rs) 和 [Node.js 分支的任务日志](https://github.com/kyuphoenix/cloudflare-solver/blob/0d0f0c695348e5f3f4e7246eeb7e6c7e518235fa/src/tasks.js)，字段由本项目独立维护。

## 资源和故障语义

SOLVER_WORKERS 是执行任务总上限；MAX_QUEUE 包含正在做或等待代理预检的任务。MAX_TASKS 包含所有未过期记录。超过上限返回兼容错误，不无限创建进程。每个 Cloudflare 任务独占一个 cf-solve 子进程，stdout 有界，stderr 持续排空并丢弃，不写入结果表。

内存需要按“API 基线 + 并发 × 实测单进程峰值 + 余量”配置。CF_HEAP_MB 只限制 V8 heap；同容器 OOM 仍可能影响整个 API，因此不能将进程边界视为完整资源隔离。

所有名额占满时 /health 仍返回 ok，available=0。/ready 在引擎不存在、哈希不符、必需旧后端不可用或 WARP 不可用时返回 503。旧服务后台检查使用不完整请求确认端点和认证，不会创建任务。

退出时先拒绝新任务并取消队列，运行任务有 SHUTDOWN_GRACE_SECONDS 排空预算；超时后取消并回收子进程。Compose 预留 60 秒停止宽限。

旧服务没有取消 API。外部任务超时后，本服务保留后端配额并继续有界轮询，直到确认旧任务结束；无法确认终态则隔离该 provider，使其不再接新任务。排查后应同时重启旧后端和 API，避免未知远端任务继续占资源。API 关闭本身无法终止外部旧服务中的求解。

## 迁移差异

| 项目 | 迁移行为 |
| --- | --- |
| 默认并发 | 从浏览器模板的 8 改为 2；显式 SOLVER_WORKERS 优先 |
| 旧浏览器容量变量 | 显式设置时按参考解析与 clamp 规则转换成并发；不创建对应浏览器 |
| 超时 | timeOut 仍是毫秒，请求 timeout 仍是秒；新增父进程硬截止 |
| WARP | 保留 0/1 开关，默认 0；设为 1 时必须由用户提供 WARP_PROXY_URL |
| 浏览器配置 | core 不使用 HEADLESS、CHROME_BIN、Xvfb 等配置 |
| 代理 | 保留 host:port:user:pass 简写，推荐规范 URL；HTTPS 证书保持严格校验 |
| cookies | 当前上游只导出原始 host 的集合，无真实 domain/path |
| reCAPTCHA | 要使用 legacy-http 后端，不能仅凭同名端点存在判断可用 |
| 持久性 | 与参考服务相同，重启任务丢失 |
| 多副本 | 未实现共享队列/存储；需明确任务路由，不能直接任意分发轮询请求 |

WARP 代理由用户自行部署；本项目不提供对应镜像、Compose 服务、账号注册或持久卷。直接在 .env 设置 WARP=1 与从 solver 容器可达的 WARP_PROXY_URL，然后使用普通 compose.yaml 启动即可。启用时缺少、空白或非法地址会拒绝启动；设为 WARP=0 时忽略该地址，继续按请求 proxy、DEFAULT_PROXY、直连的顺序选择出口。

启用 WARP 后会通过该代理检查 Cloudflare trace 的有效 IP 和 warp=on/plus。代理不可用时 /ready 返回 503，未自带 proxy 的任务失败，不回退到 DEFAULT_PROXY 或直连。请求显式提供的代理仍具有最高优先级。

## 更新和回滚

1. 使用 Git-only 更新脚本选择 release tag 或完整提交，检查上游差异，保持子模块无本地补丁。
2. 提交 Conventional Commit，例如 chore(upstream): update pinned solver version。
3. 等待两个架构的远程测试与镜像验证，检查声明的实际目标场景。
4. 发布已验证镜像，部署端更新 digest 后拉取并重建容器。
5. 回滚直接恢复上一个已验证 digest；源码可以 revert 更新提交。

不在容器启动时 fetch，不执行 update --remote，不让镜像运行依赖上游 main 的即时状态。包装层和上游原生依赖的版本分别维护。

## 验证范围

自动测试覆盖接口参数合并、凭据优先级、key 隔离、TTL、队列与执行预算、输出限额、子进程回收和旧服务故障。镜像 smoke 使用 CI runner 上的自有 HTTP fixture，只验证引擎实际运行及完整 API 链路，不会伪造验证码通过率。

发布前还应在自有或授权环境验证：Turnstile token 的服务端校验、整页挑战通过及同出口同 UA 重放、需要的跨域 cookie 行为、部署用代理协议及认证、WARP 网络出口。未做的项目必须保留为未验证，不用上游 README 的性能数字替代本项目实测。
