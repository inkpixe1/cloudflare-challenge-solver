# 发布与恢复

发布流程参考 [SignPlex 的 tag 工作流](https://github.com/suprelory/signplex/blob/036692509819df89364dcdb958eac3124daa6a67/.github/workflows/release.yml) 和 [版本注入与归档](https://github.com/suprelory/signplex/blob/036692509819df89364dcdb958eac3124daa6a67/.goreleaser.yaml)，本项目复用自己的原生双架构 Rust/Docker 验证。所有安装、测试、构建和打包仅在 GitHub 托管 runner 进行。

## 创建新版本

1. 将变更合并 main，等待主干检查完成。
2. 在该提交上创建 annotated tag 并推送。以下版本号仅为示例，请选择未发布的实际版本：

~~~sh
git tag -a v1.2.1 -m "Release v1.2.1"
git push origin v1.2.1
~~~

支持严格 SemVer 的 vX.Y.Z 及 vX.Y.Z-rc.1 等预发布。版本最多 64 个字符，不支持 +build 元数据；数字段及纯数字预发布标识不能有多余前导零。其他 v* 标签会在构建前失败。tag 提交必须已经合并 main。tag 的远程推送事件是创建新版本的唯一入口，日常构建和手动 image 均不发布。

需要预先验证正式版的构建和离线归档路径时，可手动运行 image，填写不带 v 的 version。该入口只生成 CI artifacts，不会推送镜像、创建 Release 或维护 latest。

## 自动执行的步骤

1. prepare 校验 tag、main 祖先关系、子模块与依赖锁，解析包装层和上游的完整提交。
2. validate 调用 image，再复用 verify。完成双架构契约、进程、日志、发布逻辑与工作流语法检查；原生构建并运行两个架构的镜像。/version、启动日志和 OCI labels 使用相同的构建版本；容器运行环境不能覆盖该版本。
3. publish 加载已经验证的镜像归档，检查版本、提交和架构，推送单架构镜像并合并 manifest。发布阶段不重新编译镜像。
4. 自动生成 Release Notes、部署包、发布清单和 SHA256SUMS。创建草稿、上传并逐项核验附件后，自动公开 Release。预发布 tag 对应 prerelease。
5. 稳定版调用 latest 工作流，等待全局串行执行后重新查询所有已公开稳定版，按数字 SemVer 选择最高版本。同步对应 manifest digest 到 latest，并验证 digest 和双架构平台。

正式镜像提供 vX.Y.Z、X.Y.Z 两个别名。追溯标签使用 sha-<完整提交>-<版本>，另有 -amd64、-arm64 后缀，避免同一提交的不同版本互相覆盖。版本标签已经存在时，只有 digest 一致才允许继续。生产部署可固定 release-manifest.json 中的 digest。

包装层服务版本由 tag 提供，开发镜像显示 dev-<短提交>，没有注入元数据的开发二进制显示 dev。Cargo.toml/Cargo.lock 仅维护内部 Rust 包元数据与依赖，不需要为服务发版修改它们；上游 gitlink 和依赖锁独立维护。源 OpenAPI 为 dev，Release 部署包会渲染为实际版本，环境模板固定本次版本镜像。CHANGELOG 保留已有历史，后续版本说明由 GitHub Releases 自动生成。

## 发布产物

| 附件 | 内容 |
| --- | --- |
| solver-amd64.tar.gz | 已验证的 amd64 主服务镜像，使用正式版本标签 |
| solver-arm64.tar.gz | 已验证的 arm64 主服务镜像，使用正式版本标签 |
| deployment.tar.gz | Compose、兼容后端 Compose、版本化环境示例、OpenAPI、README 和许可证 |
| release-manifest.json | tag、版本、源码提交、上游提交、各平台和整体 manifest digest、引擎二进制校验和 |
| SHA256SUMS | 其余四个附件的 SHA-256 |

解压部署包后，README 的仓库文档链接固定指向该 tag 的 GitHub 内容。下载附件后先检查 SHA256SUMS；离线镜像在部署机通过 docker load 导入即可，不需要编译。普通分支 artifacts 保留 CI 名称，不能当作正式 Release。

## latest 与失败恢复

latest 表示最高已公开稳定版，不表示主干。草稿、rc/beta/alpha 和普通分支不会被选择；补发旧版本或重跑旧流程也会重新选择最高版本，不会将 latest 降级。同步针对完整多架构 manifest，而不是某一架构镜像。

GitHub Release 与 GHCR 没有跨服务原子事务。发布中断时可能已经存在版本镜像，但 Release 仍为草稿。应在 Actions 中重跑失败的 jobs，复用同一运行、同一 SHA 的 artifacts；30 天保留期到期后不要覆盖已有版本，应排查并选择新的版本。

重试会跳过 digest 一致的版本镜像及 SHA-256 一致的已上传附件，清理草稿中未完成的附件后重新上传。内容不一致会报错，不能覆盖已发布版本或已有的不同附件。已公开且来源一致的完整版本在重新运行时直接保留。

latest 同步失败可单独重跑该 job，也可以从 main 手动运行 latest 工作流修复。这个入口只查询已公开稳定版并同步镜像别名，不构建镜像、不创建 Release。首次启用时支持没有 release-manifest.json 的历史版本，验证现有版本镜像为 amd64/arm64 后补齐 latest，不修改历史附件。

发布成功不会自动修改任何部署机。部署端选择 latest、版本或 digest 后，执行 docker compose pull solver 和 docker compose up -d solver，并检查 /ready 与带鉴权的 /version。
