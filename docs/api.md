# HTTP API

兼容基线为 [kyuphoenix/cloudflare-solver](https://github.com/kyuphoenix/cloudflare-solver) 的固定提交 [c6fc6ef40a269638eb51d6e10a96ca7f7a338b78](https://github.com/kyuphoenix/cloudflare-solver/tree/c6fc6ef40a269638eb51d6e10a96ca7f7a338b78)。对外采用提交 taskId，再轮询结果的方式。

机器可读契约见 [OpenAPI 3.1](openapi.json)。

响应包含本服务生成的 X-Request-ID，可用于关联请求日志。后台任务日志同时包含该请求的 request_id 和返回的 taskId（日志字段 task_id）。

## 鉴权

设置 API_KEY 后，/health 和 /ready 以外的端点需要以下任一凭据，优先级从上到下：

1. X-API-Key 请求头。
2. Authorization: Bearer 请求头，Bearer 大小写不敏感。
3. query 中的 api_key。

高优先级凭据非空但错误时，不回退到低优先级凭据。API_KEY 支持逗号分隔多个 key；每个 key 的任务隔离。认证失败 HTTP 401，响应：

~~~json
{"errorId":1,"errorCode":"ERROR_KEY_DOES_NOT_EXIST","errorDescription":"Unauthorized"}
~~~

API_KEY 为空时保留开放行为。与参考源码相同，仍按提交的凭据区分任务 owner；没有提供凭据时使用公共 owner。

## 提交任务

GET 使用 query，POST 使用 JSON。POST 按字段优先使用 body，缺省或 null 时回退 query；query 同名参数取第一个。timeout 支持 JSON 数字和整数字符串。未知字段忽略，非法 JSON 按无 body 处理并继续读取 query。

| 参数 | 含义 |
| --- | --- |
| url | 必填，绝对 http/https URL |
| sitekey | token 类任务必填；reCAPTCHA 为 1–128 个字母、数字、横线或下划线 |
| action | 可选；reCAPTCHA 只允许字母、数字、下划线、斜线 |
| cdata | 可选，Turnstile cData |
| proxy | 可选，客户端显式出口优先于 WARP 和 DEFAULT_PROXY |
| timeout | 可选，秒，整数 clamp 到 10–180；无法解析时用 timeOut |

路径：/turnstile、/cf_clearance、/recaptcha_v3、/recaptcha_enterprise_v3。均支持 GET/POST。成功提交立即返回 HTTP 200：

~~~json
{"errorId":0,"taskId":"b4a46b7d132e402c89ac3c911e3b9a21"}
~~~

core 没有 reCAPTCHA provider 时仍按异步流程返回 taskId，最终错误明确说明能力未配置。是否可用应查看 /capabilities。

代理接受 http、https、socks4、socks4a、socks5、socks5h，可带 URL 编码凭据；不写协议时按 http，socks 别名按 socks5。保留 host:port:user:pass 旧式简写，推荐统一为 http://user:pass@host:port。HTTPS 代理严格校验证书，不继承旧的 PROXY_TLS_INSECURE 开关。协议支持列表表示解析与转交能力，部署代理的实际兼容性需在自己的网络验证。

WARP 是服务端配置：默认 WARP=0；WARP=1 时必须由用户自行提供 WARP_PROXY_URL，本服务只接入该代理。未指定请求 proxy 时，出口依次使用已启用的 WARP_PROXY_URL、DEFAULT_PROXY、直连；启用的 WARP 出口不可用时返回 ERROR_PROXY_UNREACHABLE，不回退。WARP=0 时忽略 WARP_PROXY_URL。

## 查询结果

GET /result?id=...，或 POST /result，body 为 id 字段。建议每秒轮询。处理中：

~~~json
{"errorId":0,"status":"processing"}
~~~

token 成功：

~~~json
{"errorId":0,"status":"ready","solution":{"token":"..."},"elapsed_time":4.23}
~~~

clearance 成功：

~~~json
{
  "errorId":0,
  "status":"ready",
  "solution":{
    "cf_clearance":{"name":"cf_clearance","value":"...","domain":"","path":"/"},
    "cookies":[{"name":"cf_clearance","value":"...","domain":"","path":"/"}],
    "userAgent":"Mozilla/5.0 ...",
    "user_agent":"Mozilla/5.0 ...",
    "ip":"203.0.113.1"
  },
  "elapsed_time":1.23
}
~~~

只有上游明确报告 cleared=true 才成功；不会启用“收到 cookie 就提前返回”的 --clearance-only。无挑战页面可以成功但不含 cf_clearance。cookies 为空时省略，ip 未知时省略。domain 空串及 path=/ 是旧接口呈现，不代表真实 cookie 元数据。当前上游只导出原始目标 host 的 cookies。

elapsed_time 为求解耗时秒数，四舍五入到两位；不包含排队。任务从提交起保留 600 秒，完成前后都不会延长 TTL。重复查询不消费结果；重启会丢失全部内存任务。

## 错误

~~~json
{"errorId":1,"errorCode":"ERROR_CAPTCHA_UNSOLVABLE","errorDescription":"solver execution timed out"}
~~~

| errorCode | HTTP | 含义 |
| --- | --- | --- |
| ERROR_KEY_DOES_NOT_EXIST | 401 | 凭据错误或缺失 |
| ERROR_WRONG_PAGEURL | 200 | 请求参数错误 |
| ERROR_WRONG_PAGEURL | 404 | 未知路径或非 GET/POST 方法 |
| ERROR_WRONG_CAPTCHA_ID | 200 | 缺失、越权、不存在或过期的 taskId |
| ERROR_NO_SLOT_AVAILABLE | 200 | 队列/存储已满、排队超时或服务正在关闭 |
| ERROR_PROXY_UNREACHABLE | 200 | 客户端指定代理的预检失败，或启用的 WARP 不可用 |
| ERROR_CAPTCHA_UNSOLVABLE | 200 | 失败、执行超时、崩溃、无效输出或能力未配置 |

预检与执行共享的接入队列有上限。超过 10 MiB 的 POST body 返回 HTTP 413，读取超过 15 秒返回 408；同样使用上述 JSON 错误外形。不会对客户端回显上游 stderr、带密码代理串或原始后端错误。

## 健康和扩展接口

/health 保留参考结构，满载仍为健康：

~~~json
{"status":"ok","dyno":"local","capacity":2,"available":2,"active":0}
~~~

/ready 返回 HTTP 200 或 503；只查询缓存的状态，不创建求解任务。/version 返回包装层与引擎完整版本及哈希。/capabilities 的 tasks 对象逐类报告 supported、provider、ready；同时说明代理解析列表及任务是否持久化。
