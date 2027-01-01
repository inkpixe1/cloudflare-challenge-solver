# 运行、升级与验证

## 交付与构建约束

本服务器禁止任何直接或间接构建。不要在这里运行 cargo build/test/clippy、Docker build、依赖安装或可能触发构建的开发命令。本仓库的测试和镜像构建由 GitHub 托管的外部 runner 执行；自托管 runner 若仍位于本服务器也不允许使用。

本机可做 Git 操作、读取源文件、静态审查和取回远程日志/源码 artifact。scripts/check-source.py、scripts/update-upstream.sh 只处理配置或 Git，不安装或构建。scripts/image-smoke.py 会运行容器，只用于外部 CI 的镜像验证。

## 工作流

verify 原生验证 amd64、arm64 上的 API、任务、进程及旧后端契约。image 独立构建两个 Cargo 项目，执行容器验证，并生成各架构的 solver-image artifact。归档包含 solver-ci:<arch> 与 warp-ci:<arch> 两个镜像。

普通分支构建不推送 GHCR。通过 GitHub Actions 页面手动运行 image 并选择 publish，或由正式 v* 标签触发发布，才生成 GHCR 多架构镜像。工作流通过后可查看摘要中的 digest，再更新部署机 .env 中的 SOLVER_IMAGE。WARP 镜像仓库在同一路径末尾加 -warp。

upstream-check 需要仓库允许工作流创建 PR。可以配置 UPSTREAM_UPDATE_TOKEN；未配置时使用 GITHUB_TOKEN。机器人提 PR 后的验证由同一工作流显式调用，不依赖 push/PR 事件是否会被 GitHub 再触发。任何更新都不会自动合并或修改运行容器。

源码版本以主仓库 gitlink 为准，engine.json 只是构建产物。镜像记录完整 wrapper revision、engine revision、平台、适配器契约和二进制 SHA-256；/version 与 OCI labels 可用于排障。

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
| WARP | core 缺省关闭，需显式启用并配置可用出口 |
| 浏览器配置 | core 不使用 HEADLESS、CHROME_BIN、Xvfb 等配置 |
| 代理 | 保留 host:port:user:pass 简写，推荐规范 URL；HTTPS 证书保持严格校验 |
| cookies | 当前上游只导出原始 host 的集合，无真实 domain/path |
| reCAPTCHA | 要使用 legacy-http 后端，不能仅凭同名端点存在判断可用 |
| 持久性 | 与参考服务相同，重启任务丢失 |
| 多副本 | 未实现共享队列/存储；需明确任务路由，不能直接任意分发轮询请求 |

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
