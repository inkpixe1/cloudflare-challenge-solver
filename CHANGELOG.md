# 版本记录

## 未发布

- 移除上游不支持的 /recaptcha_v3、/recaptcha_enterprise_v3 求解接口；鉴权通过后返回 HTTP 404，不再创建任务，/capabilities 仅列出 Turnstile 与 cf_clearance。
- 移除旧服务 HTTP provider、LEGACY_* 与 CLOUDFLARE_PROVIDER 配置，以及兼容后端 Compose 文件；部署包仅包含主服务 Compose。
- 新增 v* tag 自动发版：统一构建时版本，复用已验证镜像，自动生成 Release Notes、部署包、发布清单及 SHA256SUMS，并核验附件后公开 Release。
- 自动维护最高已发布稳定版的 latest 多架构镜像别名；支持历史正式版补齐、串行同步、旧版本重跑及失败恢复。
- 补齐任务接收、排队、执行、成功/失败、拒绝、就绪变化及关闭排空的结构化日志；通过 request_id、task_id 关联异步任务，响应新增 X-Request-ID。
- 默认记录任务类型、目标 origin、provider、代理来源、容量和分阶段耗时；轮询与探活细节使用 DEBUG，并对凭据和结果内容保持脱敏。
- 移除内置 WARP 镜像、Compose 服务及账号注册代码；后续构建、发布和离线镜像归档仅包含主服务。
- 保留 WARP=0/1 开关，默认关闭。启用时必须由用户提供 WARP_PROXY_URL；缺失、空白或非法地址拒绝启动，关闭时忽略该地址。
- 保留外部 WARP 代理的就绪检查、请求代理优先级和不可用时拒绝执行的行为。以下已发布版本保留当时的产物记录。

## v1.2.0 — 2027-01-01

本项目首次发布兼容 HTTP API 与 Docker 交付。包装层版本为 1.2.0；上游引擎独立固定为 [proofofbots/cloudflare-challenge-solver v1.2.0](https://github.com/proofofbots/cloudflare-challenge-solver/tree/81bc7e2c14916f9238e9c8e2ff2d21a9e1d90b40)。

### 功能

- 上游以 Git submodule 固定完整提交，通过 JSON CLI 独立进程调用，包装层与上游分别维护依赖锁。
- 提供 Turnstile、cf_clearance、异步任务查询、鉴权、按 key 隔离、有界队列、超时及进程回收。
- 提供健康检查、就绪状态、双版本信息和实际能力查询接口。
- 可选 HTTP provider 对接 [kyuphoenix/cloudflare-solver](https://github.com/kyuphoenix/cloudflare-solver)，补齐两个 reCAPTCHA v3 端点；可选 WARP sidecar 提供出口。
- 提供 amd64/arm64 Docker 镜像、仅使用预构建镜像的 Compose 配置、OpenAPI、升级与回滚文档，以及上游候选版本 PR 工作流。

### 发布产物

主服务镜像：

```text
ghcr.io/inkpixe1/cloudflare-challenge-solver:1.2.0
ghcr.io/inkpixe1/cloudflare-challenge-solver:v1.2.0
```

可选 WARP 镜像：

```text
ghcr.io/inkpixe1/cloudflare-challenge-solver-warp:1.2.0
ghcr.io/inkpixe1/cloudflare-challenge-solver-warp:v1.2.0
```

每个镜像标签包含 linux/amd64、linux/arm64 两种架构。Release 附带各架构镜像归档及 SHA256SUMS；每份归档包含 solver-ci:<arch> 和 warp-ci:<arch>，可在部署机通过 docker load 导入。生产部署建议使用镜像 digest。

### 验证与运行边界

- 构建、契约测试、每架构 50 轮子进程生命周期测试、Clippy、格式检查和镜像 smoke 测试由 GitHub 托管的远程 runner 执行。
- 默认并发为 2，WARP 默认关闭；任务保存在内存中，自提交起保留 600 秒，服务重启后丢失。
- core 直接支持 Cloudflare 两类任务；reCAPTCHA v3 需要启用可选参考后端。
- 上游 cookies 导出范围为原始目标 host；跨域场景需按实际业务验收。
- 受控目标的自动测试验证接口与引擎链路；真实验证码通过率、WARP 外部隧道及部署代理组合需要在自有或授权环境验证。
