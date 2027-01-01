# 上游引用、兼容 API 与 Docker 交付设计

设计日期：2027-01-01。本文保留实施前的设计与基线，便于核对取舍；当前实现、部署方式和验证范围见 README.md、docs/api.md 与 docs/operations.md。

## 1. 结论与范围

建议采用“固定提交的 Git submodule + 独立 CLI 进程 + 本项目自有 API/任务层”。本项目负责稳定的服务接口，上游负责求解；两者通过 cf-solve 的参数和 JSON 输出交互。

这里的解耦有四个可验收的含义：

1. 上游目录保持原样，不在其中增加 HTTP 服务、修改 Cargo.toml 或维护私有补丁。
2. API、任务状态、配置、错误码不引用 research_cf 的任何 Rust 类型；根工作区不依赖或链接上游 crate。
3. 上游升级以独立 PR 更新一个 gitlink；通过适配契约及远程构建后才进入发布镜像。
4. 上游崩溃、超时或输出变化可以在适配器边界处理，不要求更改已有客户端。

上游 CLI 本身仍是外部契约，不能承诺任意上游版本无条件兼容。破坏性升级只允许影响对应适配器及其测试，不能把变化传播到 HTTP DTO 和任务层。

“与参考项目相同 API”分为两个交付范围：

| 交付方式 | Cloudflare 两类任务 | reCAPTCHA v3 两类任务 | 定位 |
| --- | --- | --- | --- |
| core 单镜像 | 使用本次引用的上游 | 端点存在，返回明确的未配置能力错误 | 仅需要 Cloudflare 的部署 |
| compat Compose 套件 | 使用同一个 core 镜像及上游 | 经独立 HTTP provider 调用参考服务 | 完整替换参考项目时的验收及部署方式 |

建议把 compat 作为“完整 API 兼容”的交付目标，同时保留轻量的 core 镜像。仅部署新上游无法承诺 reCAPTCHA 求解能力相同；不能以空 token 或通用失败掩盖这个差异。实际 token、cookie、成功率与延迟也不能作为两个不同引擎逐字相同的承诺。

## 2. 已核实的项目基线

以下 GitHub 仓库与固定提交是本设计的核对基线，不把浮动分支视为版本依据：

| 对象 | 仓库与固定基线 |
| --- | --- |
| 本项目 | [inkpixe1/cloudflare-challenge-solver](https://github.com/inkpixe1/cloudflare-challenge-solver) |
| 上游来源 | [proofofbots/cloudflare-challenge-solver](https://github.com/proofofbots/cloudflare-challenge-solver) |
| 上游调研快照 | [6eb02738cc1ff4a104acde78937b5b4502c1ad47](https://github.com/proofofbots/cloudflare-challenge-solver/tree/6eb02738cc1ff4a104acde78937b5b4502c1ad47) |
| 可用的标签基线 | v1.2.0 对应 [81bc7e2c14916f9238e9c8e2ff2d21a9e1d90b40](https://github.com/proofofbots/cloudflare-challenge-solver/tree/81bc7e2c14916f9238e9c8e2ff2d21a9e1d90b40) |
| 两个上游提交的差异 | 调研快照相比该标签只修改 README 的日期，求解源码相同 |
| 参考项目 | [kyuphoenix/cloudflare-solver](https://github.com/kyuphoenix/cloudflare-solver)；固定提交 [c6fc6ef40a269638eb51d6e10a96ca7f7a338b78](https://github.com/kyuphoenix/cloudflare-solver/tree/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78) |

建议第一版引用 v1.2.0 对应的完整提交 SHA；实施时仍需在远程 CI 验证，不把标签名称本身当成不可变锁。

主要代码证据：

| 文件 | 与本设计相关的事实 |
| --- | --- |
| 参考项目 [docs/api.md](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/docs/api.md)、[src/server.rs](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/src/server.rs) | 提交任务、轮询、三种鉴权方式、JSON 外形、错误码和参数优先级 |
| 参考项目 [src/tasks.rs](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/src/tasks.rs) | 任务以 key 隔离；当前 TTL 从提交时间起计算 |
| 参考项目 [src/main.rs](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/src/main.rs)、[docs/environment-variables.md](https://github.com/kyuphoenix/cloudflare-solver/blob/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78/docs/environment-variables.md) | 默认执行预算 29 秒、排队预算 20 秒、WARP 与默认代理优先关系 |
| 上游 src/bin/cf-solve.rs | 已有 --json；成功结果含 cleared、cookies、user_agent、exit、turnstile；失败可有 JSON 及非零退出码 |
| 上游 src/solve.rs | --wait 对每轮设置时间上限，多轮还可能继续运行；导出的 cookies 取原始目标 host 对应的集合 |
| 上游 src/options.rs、src/lib.rs | 提供 Cloudflare/Turnstile 能力，未见与参考项目 reCAPTCHA v3 对应的公开求解接口 |
| 上游 src/machine.rs | 默认 profile 已通过 include_str! 嵌入，不依赖运行时源码目录 |
| 上游 Cargo.toml、build.rs | 含 V8、图像编解码及原生依赖；Linux 存在与 V8/ICU 配套的链接处理 |
| 上游 .github/workflows/release.yml | 已按 Linux amd64/arm64 等平台分别构建 |

本次仅通过源文件、版本记录及配置进行静态核对；未运行构建、依赖安装或测试命令。

## 3. 架构与职责

~~~mermaid
flowchart TD
    Client[现有客户端] --> API[兼容 HTTP API]
    API --> Auth[鉴权与参数归一化]
    Auth --> Tasks[TaskService 与 TaskStore]
    Tasks --> Scheduler[有界队列 / 并发 / 超时]
    Scheduler --> Contract[自有 SolverProvider 契约]
    Contract --> CF[ProofofbotsCliProvider]
    Contract --> Legacy[LegacyHttpProvider 可选]
    CF --> Child[每任务独立 cf-solve 进程]
    Child --> Upstream[只读固定版本的上游引擎]
    Legacy --> Old[参考服务独立容器]
    Child -.-> Egress[默认代理或用户提供的 WARP 代理]
~~~

| 模块 | 拥有的职责 | 允许依赖 |
| --- | --- | --- |
| compat API | 路径、方法、鉴权、参数合并、旧 JSON 与 HTTP 状态码 | 自有领域模型和任务服务 |
| TaskService | taskId、owner、状态转换、TTL、查询 | Provider 接口、调度接口、存储接口 |
| Scheduler | 有界入队、公平调度、队列超时、执行截止时间、关闭排空 | 自有模型及 Provider 接口 |
| ProofofbotsCliProvider | 参数生成、进程生命周期、输出解析、上游结果归一化 | 标准进程 API、自有契约 |
| LegacyHttpProvider | 旧服务提交与轮询，转换为自有结果 | 自有契约、HTTP 客户端 |
| third_party/cf-engine | 原样保存上游 Git 内容 | 上游自己的依赖和锁文件 |

上游不应知道 API_KEY、taskId、旧接口路径、队列或 Redis。HTTP handler 也不应知道上游的 --sitekey、--json 或具体 JSON 字段名。

建议本项目 API 使用 Rust + Axum/Tokio + Serde；这属于新的包装层，不复用参考项目手写 HTTP/JSON 解析器。框架默认的 404、405、参数错误响应需要显式转换为兼容格式。具体依赖版本在实施时锁定，以远程 CI 的结果为依据。

## 4. 仓库组织与上游引用

建议最终结构：

~~~text
.
├── Cargo.toml                 # 仅本项目包装层 workspace
├── Cargo.lock                # 包装层依赖锁
├── crates/
│   ├── solver-contract/       # 自有 Job、Result、Error、Provider 接口
│   ├── solver-api/            # HTTP、任务服务、调度与入口
│   ├── provider-proofofbots/  # CLI 进程适配器
│   └── provider-legacy-http/  # 可选的参考服务 HTTP 适配器
├── third_party/
│   └── cf-engine/            # Git submodule；保留上游 Cargo.lock
├── upstream/
│   └── engine.toml           # 子模块路径、二进制名、适配器契约标识
├── tests/
│   ├── compatibility/        # HTTP 输入输出契约
│   ├── fixtures/upstream/    # 各支持版本的上游 JSON 样本
│   └── process/              # 超时、崩溃、输出限额与进程回收
├── docker/
│   └── Dockerfile            # 包装层、上游各自独立构建阶段
├── compose.yaml              # core 预构建镜像
├── compose.compat.yaml       # 增加参考服务；只经内部网络访问
├── .env.example
├── .github/workflows/
│   ├── verify.yml
│   ├── image.yml
│   └── upstream-check.yml
└── docs/
    ├── integration-design.md
    ├── api.md
    └── operations.md
~~~

根 Cargo workspace 明确 exclude third_party/cf-engine。API 与上游各自拥有 Cargo.lock、构建目录和依赖版本，不用 workspace dependencies 或 [patch] 强制统一它们。

submodule 的路径固定，仓库地址用无需开发者 SSH key 的公开 HTTPS 地址。正常 CI 使用 actions/checkout 的递归子模块选项，并检出主仓库记录的 gitlink；不在构建或启动时执行 submodule update --remote。

预期的 .gitmodules 内容：

~~~ini
[submodule "cf-engine"]
    path = third_party/cf-engine
    url = https://github.com/proofofbots/cloudflare-challenge-solver.git
~~~

gitlink 是源码版本的唯一权威记录。engine.toml 不再重复保存第二份提交 SHA；构建时从实际 gitlink/HEAD 导出 engine.json，内含 wrapper revision、engine revision、标签说明、目标架构、二进制哈希及适配器契约版本。CI 校验子模块 HEAD 与 gitlink 一致、工作区无差异。

接入已有上游克隆时，应先记录其远端、完整 SHA、分支、未提交及未跟踪内容，并保留备份。上游只通过规范的 third_party/cf-engine 子模块引用，不将独立克隆当作普通源码目录提交，以免形成缺少 .gitmodules 定义的嵌套仓库引用。

引用方式比较：

| 方案 | 升级方式与代价 | 选择 |
| --- | --- | --- |
| submodule + CLI | 更新 gitlink，校验参数与 JSON 契约；构建和故障边界清楚 | 第一版推荐 |
| Cargo git dependency + 独立适配 crate | 可以隔离类型，但同进程共享原生依赖、链接、崩溃和版本约束 | 有性能证据后再评估 |
| subtree / 复制源码 | 源码混入主仓库，容易产生本地修改及重复维护 | 不采用 |
| 每次启动下载 main/latest | 运行结果不可复现，部署时引入额外可用性依赖 | 不采用 |
| 固定 release 二进制 + 校验和 | 可减少本项目 CI 编译，但必须另外锁定平台文件哈希及与源码的对应关系 | 后续可选模式 |

首版只做一种确定的源码构建路径，避免“下载失败就换版本或改为现场编译”的隐式回退。

## 5. 对外 API 兼容契约

以参考项目上述固定提交作为 v1 契约基线。OpenAPI 文档、样例和兼容测试放在本项目；运行镜像不需要挂载参考项目源码。

| 端点 | 方法 | 对外行为 | 默认 provider |
| --- | --- | --- | --- |
| /turnstile | GET、POST | 提交后立即返回 errorId=0、taskId | proofofbots-cli |
| /cf_clearance | GET、POST | 同上 | proofofbots-cli |
| /recaptcha_v3 | GET、POST | 同上，经典版 v3 | legacy-http，compat 部署启用 |
| /recaptcha_enterprise_v3 | GET、POST | 同上，Enterprise v3 | legacy-http，compat 部署启用 |
| /result | GET、POST | processing、ready 或兼容错误体 | 本项目 TaskStore |
| /health | GET、POST | 保留 status、dyno、capacity、available、active | 本项目运行状态 |

参考实现实际接受 POST /health，文档只写 GET，兼容层按已实现行为保留。新增 /version、/capabilities、/ready 可以作为扩展端点，除健康及就绪检查外遵守鉴权，不改变旧端点外形。

### 5.1 请求解析与鉴权

- 保留 url、sitekey、action、cdata、proxy、timeout、id 的字段名。
- GET 读取 query；POST 逐字段优先读取 JSON body，字段不存在时回退 query。未知业务字段忽略。
- query 同名参数取第一个；timeout 同时支持 JSON 数字和字符串形式。
- url 限 http/https；Turnstile、reCAPTCHA 的 sitekey 必填；reCAPTCHA action 保留参考项目允许的字符集合。
- 请求 timeout 以秒为单位，合法整数 clamp 到 10–180；缺省或无法解析时用服务端 timeOut，单位仍为毫秒，默认 29000。
- API_KEY 支持逗号分隔多 key；为空时保留开放接口行为。鉴权选择顺序按源码保留：X-API-Key → Authorization: Bearer → query.api_key。优先凭据无效时，不改用更低优先级的有效凭据。
- /health 公开，认证失败 HTTP 401；保留 WWW-Authenticate 和 X-Dyno。key 轮换支持新旧 key 并存，每个 key 的任务仍隔离，不自动合并身份。
- 保留 10 MiB 请求体上限；使用成熟库处理 HTTP、JSON 和凭据比较。畸形 HTTP 不承诺复制旧解析器的所有容错行为，但不得返回框架自己的非兼容业务错误体。

### 5.2 响应

~~~json
{"errorId":0,"taskId":"opaque-task-id"}
~~~

~~~json
{"errorId":0,"status":"processing"}
~~~

~~~json
{"errorId":0,"status":"ready","solution":{"token":"..."},"elapsed_time":4.23}
~~~

~~~json
{
  "errorId":0,
  "status":"ready",
  "solution":{
    "cf_clearance":{"name":"cf_clearance","value":"...","domain":"","path":"/"},
    "userAgent":"...",
    "user_agent":"...",
    "ip":"203.0.113.1",
    "cookies":[{"name":"cf_clearance","value":"...","domain":"","path":"/"}]
  },
  "elapsed_time":12.5
}
~~~

userAgent 与 user_agent 必须来自同一个上游字段。cookie 的 domain=""、path="/" 是旧接口的兼容呈现，不能据此宣称获得了真实 domain/path。ip 只在上游确实提供有效地址时出现；不得用 API 监听地址或另一次独立直连探测来补造。

成功进入站点但没有 cf_clearance 时，允许 ready，省略 cf_clearance；没有 cookies 时按参考格式省略 cookies。所有任务失败仍是 errorId/errorCode/errorDescription，不额外增加 status="failed" 破坏现有判断。

elapsed_time 以秒返回，精度与参考保持到小数两位；正常上游结果由 elapsed_ms 换算，端到端耗时另记监控，不混入旧字段。JSON 对象键顺序、空格和数值的末尾零不作为兼容条件。

### 5.3 错误与能力缺口

| 情况 | HTTP | 旧接口 errorCode |
| --- | --- | --- |
| 凭据缺失或错误 | 401 | ERROR_KEY_DOES_NOT_EXIST |
| 参数缺失、非法 URL/sitekey/代理格式等 | 200 | ERROR_WRONG_PAGEURL |
| task 不存在、越权或过期 | 200 | ERROR_WRONG_CAPTCHA_ID |
| 排队超过 QUEUE_TIMEOUT_MS | 200 | ERROR_NO_SLOT_AVAILABLE |
| 明确的客户端代理探活失败 | 200 | ERROR_PROXY_UNREACHABLE |
| 求解失败、执行超时、引擎崩溃、输出无法解析 | 200 | ERROR_CAPTCHA_UNSOLVABLE |
| 未知路径或不支持的方法 | 404 | ERROR_WRONG_PAGEURL |

core 模式仍注册两个 reCAPTCHA 路径，完成参数校验后返回 taskId；任务终结为 ERROR_CAPTCHA_UNSOLVABLE，description 明确说明该部署未配置 reCAPTCHA provider。/capabilities 显示不支持，core 文档也不宣称完整能力兼容。compat 模式配置 legacy-http 后，按旧 API 完成真实提交与轮询。

队列已满等新增保护条件不伪装为求解失败：以同一个 ERROR_NO_SLOT_AVAILABLE 表达。正常可接收的任务仍立即返回 taskId；完全耗尽有界任务存储时，提交直接返回该兼容错误体，记录这是相对于旧实现的过载保护扩展。

## 6. 自有 Provider 契约与进程适配

自有契约的概念结构如下；这是边界模型，具体 Rust 定义在实施时确定：

~~~text
SolveJob {
  kind: Turnstile | Clearance | RecaptchaV3 | RecaptchaEnterpriseV3
  url, sitekey?, action?, cdata?
  resolved_proxy?
  execution_budget
}

SolveResult {
  token?
  cookies: [{name, value, domain?, path?}]
  user_agent?, exit_ip?
  elapsed
}

ProviderError {
  kind: InvalidInput | ProxyUnavailable | Unsolvable |
        ExecutionTimeout | Crashed | InvalidOutput | Unsupported
  public_message
  internal_diagnostic
}

SolverProvider {
  capabilities()
  solve(job, execution_context{deadline, cancellation}) -> Result
}
~~~

不在该契约中放入上游 Options、Outcome、verdict 枚举或 CLI 参数；只有 ProofofbotsCliProvider 知道它们。TaskStore 只存归一化后的必要结果，不保存网页 body、完整上游 JSON 或脚本现场。

归一化结果另设大小上限，初值建议 64 KiB；异常大的 token/cookie 集合不能绕过原始输出限额进入任务表。公开错误消息单独限长并脱敏，详细诊断不随每个已完成任务永久保存在内存中。

### 6.1 调用及结果映射

Cloudflare provider 用绝对路径启动已随镜像固定的 cf-solve，通过进程 API 逐项传参数，禁止拼接 sh -c。只开放包装层生成的参数，不把客户端任意字段变成 CLI flag。

| 任务 | 调用方式 |
| --- | --- |
| Turnstile | cf-solve <url> --json --sitekey <sitekey>，按需增加 --action、--cdata、--proxy、--wait |
| cf_clearance | cf-solve <url> --json，按需增加 --proxy、--wait；走正常完成路径 |

cf_clearance 不启用 --clearance-only，因为旧契约要求挑战已经结束，不能只因收到中间态 cookie 就成功。即使进程退出码为 0，也要校验 JSON；进程退出码为 1 时仍应读取其结构化失败输出。

| 上游 JSON | 处理 |
| --- | --- |
| cleared | 必须为 true 才进入成功分支；不能只凭 HTTP status 或 cookie 是否存在 |
| turnstile | 非空时映射到 Turnstile solution.token；缺失/空 token 判失败 |
| cookies[] | 全量保留上游实际输出的 cookies；选择其中 cf_clearance 生成旧字段 |
| user_agent | 归一化后同时输出两个旧 UA 字段 |
| exit.address | 有效地址映射 solution.ip；缺失则省略 |
| elapsed_ms | 换算旧 elapsed_time |
| body、response_headers、fingerprint 等 | 内部诊断按需使用，不存入任务结果或对外透传 |

本版上游导出的 cookies 仅来自原始 host，不能实现参考文档所称的浏览器整个 cookie jar；跨域跳转也受上游网络及 jar 设计限制。验收必须包含实际业务中的跨域场景。若确需更多域的 cookie，优先推动上游提供正式输出或增加另一 provider；不绕过进程边界读取私有内存、jar 或内部模块。

解析器允许新增 JSON 字段，但要求关键字段的类型和含义正确。缺少 cleared、字段改型、stdout 混入多段非 JSON 内容等情况应明确判 InvalidOutput，不能宽松解析成成功。固化每个支持引擎版本的成功、未挑战、挑战失败和结构化错误样本。

### 6.2 资源、超时与回收

- 每个运行中任务一个独立子进程；并发只由 Scheduler 的许可控制，不为每个已提交任务无限创建线程或进程。
- stdout、stderr 并行排空，避免管道阻塞。首版建议 stdout 总量上限 32 MiB、stderr 仅保留最后 64 KiB；超过上限终止任务并记录明确诊断。这些值是待远程压测校准的配置初值。
- 上游 --wait 仅作为协作预算；父进程另外对整个子进程设置 wall-clock 截止时间，覆盖多轮挑战、网络卡住及原生运行时卡住。
- Linux 子进程使用独立进程组。到达截止时间后发 SIGTERM，短暂宽限后 SIGKILL，随后 wait/reap；只有回收完成才释放运行许可。ready/failed 状态通过原子终结操作落库，禁止超时后被迟到的成功覆盖。
- SIGTERM 关闭服务时先停止接收新任务，处理队列任务，给运行任务有界排空时间，再终止并回收剩余进程。不能只 kill 父 API 进程留下子进程。
- 上游 heap 上限、网络线程数属于 provider 启动配置，按白名单传递；V8 heap 限制不等于进程 RSS 限制，整体仍受容器内存限制约束。

上游 CLI 本身没有本设计可依赖的 --version 契约，版本展示读构建时生成的 engine.json；不把 Cargo.toml 中的 0.1.0 误当上游 release 标签。启动预检不得访问真实目标站点，也不得下载、编译或更新引擎。

## 7. 异步任务、容量与状态

对外只保留 processing / ready / 错误；内部细分状态，方便准确处理资源：

~~~mermaid
stateDiagram-v2
    [*] --> Accepted
    Accepted --> Preflight
    Preflight --> Queued
    Queued --> Running
    Running --> Ready
    Accepted --> Failed
    Preflight --> Failed
    Queued --> Failed
    Running --> Failed
    Ready --> Expired
    Failed --> Expired
~~~

任务流程：

1. HTTP 完成认证、参数校验及能力路由，原子预留任务存储和有界待处理名额，然后返回 taskId。
2. 如请求指定代理，交给独立、有界的 preflight 池探活；失败不占引擎执行许可。不能只建立代理 TCP 连接就宣称代理可用，应验证相应代理握手及目标连接能力。
3. 通过探活后排队。preflight 等待与排队共享从接受任务起算的 admission deadline，默认 QUEUE_TIMEOUT_MS；开始运行前超出该截止时间终结为 ERROR_NO_SLOT_AVAILABLE。实际代理探测还有更短的单次预算，明确的握手/连接失败按 ERROR_PROXY_UNREACHABLE 处理。
4. 获得全局及 provider 许可，开始执行预算并启动 provider；调度器不持有 TaskStore 锁等待网络或子进程。
5. 任务只允许一次进入 Ready/Failed；成功和失败结果都可重复查询，直到过期。

调度时同时检查全局和 provider 容量；某个后端没有可用名额时，继续调度其他可运行的 provider，避免 reCAPTCHA 后端排队拖住 Cloudflare 任务。兼容字段 active 始终按实际持有的全局许可计数。

首版参数建议如下，资源相关值均需要云端压测校准：

| 配置 | 初值及语义 |
| --- | --- |
| SOLVER_WORKERS | 2；全局执行并发，所有 provider 均计入 |
| MAX_QUEUE | 32；覆盖已接受但尚未运行的任务，包含 preflight 等待，防止前置阶段绕过限流 |
| MAX_TASKS | 10000；任务表总量上限，提交时原子判断 |
| QUEUE_TIMEOUT_MS | 20000；排队预算，不算入执行预算 |
| timeOut | 29000；未指定 timeout 的默认执行预算，毫秒 |
| TASK_TTL_SECONDS | 600；兼容模式从 created_at 起算 |
| PROXY_PROBE_TIMEOUT_MS | 5000；与求解许可分开的代理预检预算 |
| SHUTDOWN_GRACE_SECONDS | 30；容器停止宽限应比它稍长 |

参考源码从 created_at 起计算 600 秒 TTL，和“结果生成后保留 10 分钟”的自然理解不同。首版兼容模式按源码保留，不悄悄改为 finished_at；以后如提供后一种策略，需要明确配置和文档。配置校验应保证总预算明显小于 TTL；管理配置不合法时拒绝启动，而非让任务仍在运行却被删除。异常情况下过期清理也必须先取消/回收执行，不能仅删除记录。

API_KEY 不同的任务不可互查。参考源码在关闭鉴权时仍用已提交的凭据字符串作为 owner，未提交凭据才为空串公共 owner；严格兼容模式保留这一细节。任务 ID 使用成熟随机 ID 实现，ID 外形保持字符串；不要求客户端依赖旧的时间戳编码。

首版 TaskStore 使用有上限的内存存储。进程重启后任务丢失，与参考项目一致；没有已授权的目标需求时不增加 Redis。多个副本直接轮询负载均衡会查不到彼此 taskId，因此扩容前必须选择其一：具备任务路由能力的粘性分发，或者共享任务存储、分布式队列与租约。普通轮询负载均衡不能视为已支持的高可用方案。

/health 的 capacity 是调度器配置的全局运行许可数，active 是已占用许可数，available = capacity - active。队列等待不计 active；满载时 available=0 仍然健康。不同 provider 的额外并发限制通过 /capabilities 或监控体现，不伪装成真实浏览器数量。

API 进程正常但引擎缺失、校验失败或所需 provider 未就绪时，/ready 返回 503。容器 healthcheck 用这一检查；/health 保留旧健康响应外形。core 的就绪要求是 Cloudflare provider；compat 的就绪还要求两个 reCAPTCHA 能力路由有效。

## 8. 代理、WARP 与可选参考服务

### 8.1 出口统一解析

保留参考项目的优先关系：请求 proxy → 已启用且就绪的 WARP → DEFAULT_PROXY → 直连。WARP 只接管未明确指定 proxy 的请求。显式启用 WARP 而出口不可用时应不就绪，不退回直连。

这层只选择实际出口并交给 provider；不实现、修改或替换上游的 TLS 指纹、挑战脚本或浏览器 profile。带凭据代理的日志、错误信息和进程诊断统一脱敏，不能透传上游包含完整代理串的原始错误文本。

参考项目接收 http、https、socks4、socks5；上游把代理解析交给 wreq，README 主要演示 http 和 socks5h。不能仅凭两个项目都接收 proxy 字符串就声称等价。远程契约测试要覆盖协议、鉴权、DNS 解析位置、HTTPS 代理证书验证及连接失败行为。已通过测试的类型才加入 /capabilities。

若某一兼容类型不能被上游正常消费，在独立的代理桥/出口模块中转换为上游支持的代理协议，优先使用成熟库，不修改上游。兼容发布必须补齐相关类型或明确降级范围；尤其不能把 HTTPS 代理静默当 HTTP 代理，也不能默认关闭证书校验。

WARP 代理由用户在项目之外自行部署和维护，本项目只保留 WARP=0/1 开关与 WARP_PROXY_URL 接入。WARP=1 时必须显式提供从求解容器可达的代理地址；缺失、空白或非法地址拒绝启动。WARP=0 时忽略该地址。Compose 使用普通 core 配置，不创建出口服务、注册账号或管理代理状态；镜像工作流仅构建和发布主服务。

### 8.2 reCAPTCHA 能力补齐

LegacyHttpProvider 仅通过参考服务已有的提交与 /result 接口工作：

1. 本项目生成对外 taskId，旧服务返回的 taskId 只作内部映射。
2. 用独立的 LEGACY_API_KEY 访问后端，不把调用者的 API_KEY 当作后端凭据。
3. 将两个 reCAPTCHA 路径、url、sitekey、action、预算和已解析出口转交后端，定时轮询并归一化结果。
4. 参考服务只绑定 Compose 内网，不暴露宿主机端口；镜像按已验收摘要固定，不使用 latest。
5. 参考服务自身关闭隐式 WARP/默认代理，或明确配置为与网关一致的出口，避免两层配置竞争。端口、密钥、资源及卷分别配置。

第一版不对 Cloudflare 任务启用自动回退到旧浏览器引擎，否则失败重试会改变资源、耗时甚至出口行为。以后如需要回退，必须作为明确的 provider 路由策略配置，并在任务开始时固定所用策略及出口。

确实依赖旧浏览器完整 cookie jar 或跨域行为的部署，可以事先将对应任务种类显式路由到 legacy-http；这与失败后自动换引擎不同。若要求所有 Cloudflare 任务必须使用新上游，就必须接受并验证其现有行为边界，不能同时承诺每一种浏览器行为完全等价。

参考服务没有公开的任务取消接口。网关超时或关闭后，后端任务可能继续运行到自身终结：LegacyHttpProvider 需保留影子运行记录及后端配额，继续有限轮询并回收；无法确认状态时应限制或暂停向该后端放量。不能宣称杀掉本地轮询 future 就释放了旧服务的实际资源。core 的子进程强制终止保证不直接适用于这个 HTTP provider。

## 9. Docker 镜像与部署

### 9.1 镜像组成

一个 core 镜像内包含本项目 solver-api、固定版本 cf-solve、engine.json、必要动态库、CA 证书和相关 LICENSE。上游 profile 当前已嵌入二进制，不必复制整个源码目录。自定义 profile 如有需求以只读挂载方式提供，并验证是否被支持。

构建分为三段，全部只在服务器之外的 CI/构建机执行：

| 阶段 | 输入 | 产物与隔离 |
| --- | --- | --- |
| api-builder | 包装层 workspace、Cargo.lock、固定 Rust 工具链 | solver-api；不编译或链接上游 crate |
| engine-builder | 固定 gitlink 的完整上游目录、其 Cargo.lock 与构建配置 | 原版 cf-solve；使用独立 Cargo 目录与 target 输出 |
| runtime | 上述产物、元数据及已确认的运行库 | 非 root 的 glibc 运行镜像 |

engine-builder 必须保留并执行上游自己的 build.rs 和构建环境；不能因依赖作为库使用而丢失 Linux 的链接处理。V8、JPEG/WebP 等依赖需要的 C/C++、CMake、NASM 等由云端构建阶段提供，实际清单根据上游锁文件及构建结果维护。

运行镜像建议与构建阶段使用同一 glibc 发行版系列并固定 digest，避免引入 Alpine/musl ABI 的额外适配。Rust 版本按上游依赖验证后固定，不照搬参考项目旧的最低版本声明。动态依赖在云端通过 readelf/ldd 等检查确认，不猜测运行库清单，也不复制旧镜像的 Chrome、Mesa、Xvfb 和字体包到 core。

镜像按 linux/amd64、linux/arm64 分别使用云端原生 runner 构建并验证，再合并 manifest。V8 和原生依赖较重，QEMU 只作可选后备，不作为双架构可用性的唯一证明。每个架构都要验证实际可执行文件及完整求解路径。

### 9.2 运行约定

- 容器入口直接 exec solver-api，由它管理子进程；Compose 开启 init，协助信号转发和僵尸进程回收。
- core 不依赖显示服务器、CHROME_BIN 或 /dev/shm 的 Chrome 调优。compat 的参考服务保留其自身镜像所需的配置。
- 非 root 用户、只读根文件系统、可写 /tmp；实际读写需求在远程容器验证后固定。
- 内存、CPU、PID 限制根据两种架构的峰值测量设置。规划时可用“API 基线 + 并发 × 单任务峰值 + 余量”，不能把 CF_HEAP_MB 当成 RSS 上界。
- 运行时不安装依赖、不从 GitHub 拉源码、不更新引擎。更新镜像是唯一默认升级方式。
- /ready 只做本地状态检查，不对真实站点求解作为 healthcheck。

示意 Compose；镜像地址与摘要须由实际发布产物替换，本次尚未发布：

~~~yaml
services:
  solver:
    image: "<本项目的 GHCR 镜像>@sha256:<已验收摘要>"
    ports:
      - "3000:3000"
    env_file:
      - .env
    init: true
    read_only: true
    tmpfs:
      - /tmp
    stop_grace_period: 35s
    restart: unless-stopped
~~~

所有提供给这台服务器的 Compose 示例仅包含 image，不包含 build；不提供以本地编译为前提的启动或更新脚本。

### 9.3 配置迁移

| 变量 | 新服务语义 |
| --- | --- |
| API_KEY、PORT、DYNO | 保留 |
| timeOut、QUEUE_TIMEOUT_MS | 保留原单位 |
| DEFAULT_PROXY、请求 proxy | 保留优先级并集中解析 |
| WARP | 0 关闭、1 启用外部 WARP 代理；启用时不允许失败后转直连 |
| WARP_PROXY_URL | 用户自行提供；WARP=1 时必填，WARP=0 时忽略 |
| SOLVER_WORKERS | 新的全局并发配置，优先于旧容量别名 |
| MAX_BROWSERS / BROWSERS、TABS | 只有显式配置旧变量时，按参考解析及 clamp 规则计算乘积，作为并发别名；不再代表真实浏览器数量 |
| HEADLESS、CHROME_BIN 等浏览器变量 | 对 core 无效，给出一次明确提示；仅在旧服务容器继续生效 |
| LEGACY_API_URL、LEGACY_API_KEY | 可选 HTTP provider 独立配置 |
| ENGINE_BIN | 固定引擎路径；部署者可配置，不能由 HTTP 请求覆盖 |

未设置任何容量变量时，新服务初始默认 SOLVER_WORKERS=2；不照搬旧镜像缺省的 8 个浏览器标签页名额。这是可见的资源默认值差异，需在迁移文档说明，不能宣称在未压测前拥有相同吞吐。

## 10. 远程 CI、发布与版本信息

本机有全局禁止构建的约束。实施阶段的 cargo build/test/clippy、Docker build、原生依赖安装、镜像打包和可能触发编译的校验，都只在明确位于本服务器之外的 CI runner 运行。不把指向本机的 self-hosted runner 当成例外。

建议三个工作流：

| 工作流 | 触发方式 | 必须完成的内容 |
| --- | --- | --- |
| verify | PR、主分支变更、手动 | 锁版本检出、API/适配器契约、进程回收、两架构编译及受控容器验证 |
| image | 发布标签、手动 | 多阶段构建、按架构测试、推送 GHCR、合并 manifest、生成依赖清单与溯源元数据 |
| upstream-check | 定时、手动 | 检查稳定上游版本或指定 SHA，生成仅更新引用的 PR；调用同一验证流程 |

PR 验证不发布生产标签；发布 job 才有 packages:write。使用维护中的官方 Actions，并在实施时固定其完整提交 SHA；升级工具及基础镜像也通过可审阅变更进入。

标签建议同时包含包装层版本和源码信息：

~~~text
1.2.0                         # 包装层发布版本
sha-<wrapper-sha>              # 包装层提交
wrapper-1.2.0-engine-81bc7e2   # 便于排障的组合标签
~~~

生产部署记录 digest；组合标签仅方便查看，不能替代完整 SHA 和 digest。latest 如提供，只能由默认分支已通过全部检查的正式发布更新，不参与构建输入和生产自动追随。

OCI labels、/version 和 CI summary 同时记录 wrapper revision、完整 engine revision、适配器契约版本、构建平台。engine.json 再保存引擎可执行文件 SHA-256、上游来源和 release 说明。镜像及发行产物保留上游 LICENSE 与第三方声明。

## 11. 上游更新与回滚流程

日常更新只需指定一个标签或完整提交；用户不必改 API 代码，也不必在运行容器中操作 Git。

统一入口 scripts/update-upstream.sh <tag-or-full-sha> 仅做 Git 状态检查及引用更新，并支持由 upstream-check 工作流以 ref 输入远程执行。更新提交遵守项目约定，例如 chore(upstream): bump engine to v1.2.1。

1. 更新工具解析目标上游 ref 为完整 SHA，检查候选来源和已有 submodule 工作区状态。
2. 仅移动 third_party/cf-engine 的 gitlink，不修改该目录的源码；生成上游提交范围和涉及 CLI、Cargo.lock、build.rs、profile 等文件的摘要。
3. 自动或人工创建更新 PR，固定记录候选 SHA；PR 验证必须显式运行，不能假设机器人创建 PR 一定会触发另一个工作流。可由同一工作流调用可复用验证 job，或采用经授权的应用令牌。
4. CI 先跑离线 JSON/参数契约，再完成云端构建、受控目标求解、两架构与容器测试。破坏性契约变化只修改对应 provider；不能靠默默放松成功条件让升级通过。
5. 合并后发布新的包装层补丁版本及镜像，记录双 revision 和 digest；部署端拉取并切换已验收镜像。
6. 回滚时恢复先前镜像 digest；源码层可 revert 引用更新。已有运行容器不因上游 main 推进而变化。

默认追踪稳定 release；确有上游紧急修复时允许手动提交 SHA 走同一流程。标签与上游 Cargo 包版本可能不同，应以 gitlink/完整 SHA 确认实际代码。

更新工具即使在本机运行也只做 Git 和清单修改，不运行安装、编译、测试或构建。定时更新只提出候选，不自动合并生产发布。任何本地未提交内容都不能被 reset --hard 或自动清理覆盖。

## 12. 验证与验收

本机阶段只做源文件及配置读取、Git 差异检查和文档校对；本次没有运行任何本地或远程构建/测试，也没有实测新的引擎通过率、性能和镜像大小。

实施后的必要验证全部放在远程 CI：

| 层次 | 关键验证 | 验收条件 |
| --- | --- | --- |
| API 契约 | GET/POST、逐字段参数优先级、三种凭据及冲突、错误码与 HTTP 状态、UA 别名、数值类型 | 与参考固定提交的有效请求行为一致；声明的差异有专门用例 |
| 任务层 | key 隔离、TTL、重复查询、排队超时、存储上限、终态竞争 | 无越权、无无限队列、无成功覆盖失败、无过期孤儿任务 |
| CLI 适配 | 成功/失败 JSON、非零退出码、字段新增/缺失/改型、错误代理输出脱敏 | 只按明确成功条件返回 ready |
| 进程生命周期 | 长时间无输出、大量 stdout/stderr、挂起、异常退出、SIGTERM | 有界内存，许可最终回收，无残留子进程 |
| 出口 | 默认代理、客户端覆盖、各协议与鉴权、坏代理、WARP 不可用 | 出口一致，行为与文档匹配，失败不静默直连 |
| 受控功能 | 自有 Turnstile 的不同配置、action/cdata、整页挑战、无挑战页面、实际业务所需跳转 | token 经自有校验端验证；clearance 用同出口和 UA 实际重放验证 |
| compat 套件 | 两个 reCAPTCHA 端点、后端认证/故障/超时、内部 ID 映射 | 外部客户端不需要更换路径或响应解析 |
| 镜像 | 两架构运行、动态库、只读文件系统、非 root、停止回收 | 每个架构独立通过；manifest 指向正确架构产物 |
| 升级/回滚 | 两个固定上游版本的适配样本和镜像切换 | wrapper API 契约不变，旧镜像可恢复 |

API 兼容测试使用同一组 fixture/mock 让两套接口产生确定结果，再单独对真实引擎做自有目标验证。不能用两次真实求解产生的随机 token/cookie 逐字比较，也不能把外部网站临时失败当作 API 契约变化。

受控目标验证是发布门槛的一部分；如果所需测试凭据或环境不可用，应明确标记该发布尚未完成哪些验证。文档中的性能及镜像体积只写本项目同版本、同架构的实际测量，不引用上游 Apple M3 的单任务数字推导 Docker 吞吐。

## 13. 实施顺序与交付物

| 阶段 | 具体交付 | 完成条件 |
| --- | --- | --- |
| 1. 固定边界 | 规范 submodule、双锁文件、solver-contract、兼容 API 文档与确定性样本 | 上游零修改；不需要求解引擎即可验证接口边界 |
| 2. 完成 core | API、内存任务表、有界调度、CLI provider、鉴权/TTL/超时/回收 | Cloudflare 两个端点的接口及引擎验证通过 |
| 3. 完成交付 | 多阶段 Dockerfile、仅拉镜像的 Compose、两架构远程 CI、版本元数据 | 可通过同一镜像直接部署并可定位双 revision |
| 4. 完整兼容 | LegacyHttpProvider、compat 部署叠加、外部 WARP 代理接入、出口协议验证 | 完整 API 范围及明确支持的代理能力验收通过 |
| 5. 简化维护 | 定时上游候选 PR、升级摘要、兼容回归、回滚文档 | 完成一次真实的升级与回滚演练 |

单独发布 core 可以先交付，但只有阶段 4 验收通过的 compat 套件可以标为“完整兼容参考服务”。Redis、分布式调度、常驻引擎 worker、多次自动回退均不进入首版必需范围。

## 14. 主要取舍与后续演进

| 取舍或限制 | 首版处理 | 后续触发条件 |
| --- | --- | --- |
| 每任务启动 V8 进程有启动及内存成本 | 换取清晰的故障与升级边界，先测量 | 有可复现瓶颈后增加常驻 worker 或独立 RPC provider，保持领域契约不变 |
| 同容器内 OOM 仍可能影响 API 进程 | 保守并发、结果及输出限额、预留内存；不把进程隔离说成完整资源隔离 | 需要更强故障隔离时把引擎放入有独立资源限制的 worker 容器 |
| 上游 JSON/flags 并非版本化的服务协议 | 锁 SHA、保留样本、关键字段严格检查 | 上游提供稳定服务协议后新增适配器 |
| reCAPTCHA 不由新上游实现 | 用独立旧服务 provider 补齐 | 有明确替代引擎需求再增加 provider |
| cookie 仅原始 host，domain/path 信息不完整 | 如实呈现及声明范围，验证业务跳转 | 上游正式补齐导出能力或需要另一 provider |
| Linux 的 V8/ICU 链接与原生依赖 | 上游独立原样构建，两架构 CI 验证 | 升级导致构建失败时更新构建配方或反馈上游，不在 API 层打补丁 |
| 内存任务重启丢失 | 与参考模式相同并明确说明 | 确需多实例或持久任务时引入共享存储与租约 |
| 真实挑战行为随外部服务变化 | 固定可复现的软件版本，受控验证后更新 | 上游发布新修复时走常规引用 PR |

## 15. 核对来源

GitHub 仓库与固定提交见第 2 节。官方文档用于核对引用和镜像方案；以下地址作为资料记录，不是构建时的浮动下载入口：

~~~text
Git submodule 模型及工作流：
https://git-scm.com/docs/gitsubmodules

Docker 多平台构建与原生节点：
https://docs.docker.com/build/building/multi-platform/

Docker 多阶段构建：
https://docs.docker.com/build/building/multi-stage/

上游已检查的源码快照：
https://github.com/proofofbots/cloudflare-challenge-solver/tree/6eb02738cc1ff4a104acde78937b5b4502c1ad47

参考项目已检查的源码快照：
https://github.com/kyuphoenix/cloudflare-solver/tree/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78
~~~
