# 更新日志 {#changelog}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/development/changelog/)

本文件记录 oxo-flow 的所有重要变更。

格式遵循 [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)，
本项目遵循 [语义化版本](https://semver.org/spec/v2.0.0.html)。

更新日志条目由 [git-cliff](https://git-cliff.org) 根据约定式提交信息自动生成。
<!-- next-header -->

## [0.38.1] — 2026-12-22 {#0381-2026-12-22}

### 错误修复 {#bug-fixes}

- **安全：** 允许清理 workdir 之外声明的 out_dir (#1675) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1685](https://github.com/Traitome/oxo-flow/pull/1685))
- **配置：** 在绝对模式框架中匹配 input_groups 生产者输出 (#1675) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1684](https://github.com/Traitome/oxo-flow/pull/1684))
- **安全：** 在 workdir 分类前解析 $HOME/${HOME} 删除操作数 (#1682) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1683](https://github.com/Traitome/oxo-flow/pull/1683))
- 共享缺失输入分类、感知 workdir 的重复归属警告，以及符号链接与 .. 的 checkpoint 解析 (#1677, #1678, #1679) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1681](https://github.com/Traitome/oxo-flow/pull/1681))
- **路径：** 规范化 manifest 拼写并基于基目录解析 lint/web 输入 (#1671) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1676](https://github.com/Traitome/oxo-flow/pull/1676))
- **运行：** 在 blocked-dependency 分类之前评估 when 门禁 (#1669) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1673](https://github.com/Traitome/oxo-flow/pull/1673))
- **试运行：** 为可选输入计入计划中的生产者 (#1667) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1668](https://github.com/Traitome/oxo-flow/pull/1668))
- **文档：** 暴露中文语言切换并修复首页原文链接 (#1666) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1666](https://github.com/Traitome/oxo-flow/pull/1666))

### 文档 {#documentation}

- 对齐 Validate API 文档、就绪状态注释与可配置文档语言链接 (#1672) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1680](https://github.com/Traitome/oxo-flow/pull/1680))

### 维护 {#maintenance}

- **徽章：** 刷新 ghcr 拉取次数徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))

### 性能 {#performance}

- **输入：** 一次性编译匹配器，并让缺失源检查仅依赖元数据 (#1670) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1674](https://github.com/Traitome/oxo-flow/pull/1674))

## [0.38.0] — 2026-12-20 {#0380-2026-12-20}

### 错误修复 {#bug-fixes_1}

- **发布：** 修复 bump-version 翻译跳过逻辑并使重基线具备幂等性 (#1665) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1665](https://github.com/Traitome/oxo-flow/pull/1665))

### 文档 {#documentation_1}

- 新增完整简体中文文档站点 (#1662) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1662](https://github.com/Traitome/oxo-flow/pull/1662))

### 功能 {#features}

- **集群：** 可选启用的 HPC placement 引擎与多调度器适配器 (#1663) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1664](https://github.com/Traitome/oxo-flow/pull/1664))

## [0.37.0] — 2026-12-19 {#0370-2026-12-19}

### 错误修复 {#bug-fixes_2}

- **集群：** 在成本停止决策之前传播被阻塞的依赖规则 ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1661](https://github.com/Traitome/oxo-flow/pull/1661))
- **环境：** 通过主机模块系统验证声明的 HPC 模块 (#1656) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1658](https://github.com/Traitome/oxo-flow/pull/1658))
- **命令行：** 在 profile、submit 和 dry-run 之间共享集群计划门禁 (#1659) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1660](https://github.com/Traitome/oxo-flow/pull/1660))
- **命令行：** 拒绝不可运行的 dry-run 计划，并预览严格验证结果 (#1646) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1654](https://github.com/Traitome/oxo-flow/pull/1654))
- **命令行：** 统一各执行路径及中断场景的运行结果计数 (#1655) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1657](https://github.com/Traitome/oxo-flow/pull/1657))
- **环境：** 仅对竞争候选环境应用静态规范检查 (#1649) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1651](https://github.com/Traitome/oxo-flow/pull/1651))
- **命令行：** 当集群提交省略 submit.sh 时警告依赖计划 (#1652) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1653](https://github.com/Traitome/oxo-flow/pull/1653))
- **集群：** 在分发时重新评估运行时 when 门禁 (#1627) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1642](https://github.com/Traitome/oxo-flow/pull/1642))
- **命令行：** 根据运行源视图判断 --samples 是否就绪 (#1644) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1647](https://github.com/Traitome/oxo-flow/pull/1647))
- **命令行：** 对 E026 无效的环境列表规范失败关闭 (#1648) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1650](https://github.com/Traitome/oxo-flow/pull/1650))
- **核心：** 在未启用 keep-going 时，必需规则失败后停止集群分发 (#1634) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1641](https://github.com/Traitome/oxo-flow/pull/1641))
- **集群：** 为空白单元格请求 parsable2 格式的 sacct 输出 (#1643) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1645](https://github.com/Traitome/oxo-flow/pull/1645))
- **核心/命令行：** 接受上游规则产生的目录输入 (#1633) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1640](https://github.com/Traitome/oxo-flow/pull/1640))
- **核心：** 当计划期通配符 when 条件覆盖运行时标志时发出警告 (#1625) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1639](https://github.com/Traitome/oxo-flow/pull/1639))
- **命令行：** 将过期的运行中检查点视为已中断 (#1630) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1638](https://github.com/Traitome/oxo-flow/pull/1638))
- **集群：** 在 Slurm cd 守卫之前解析相对 --workdir (#1631) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1637](https://github.com/Traitome/oxo-flow/pull/1637))
- **核心：** 在运行时执行由解释器引导的脚本声明 (#1623) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1629](https://github.com/Traitome/oxo-flow/pull/1629))
- **环境：** 要求 Docker ServerVersion 非空以确认守护进程可达 (#1632) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1636](https://github.com/Traitome/oxo-flow/pull/1636))
- **核心/Web：** 诊断并记录符号链接输出策略 (#1621) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1635](https://github.com/Traitome/oxo-flow/pull/1635))
- **命令行：** 当必需规则被跳过的可选上游阻塞时使运行失败 (#1624) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1628](https://github.com/Traitome/oxo-flow/pull/1628))
- **核心：** 使 when 条件括号扫描感知引号 (#1622) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1626](https://github.com/Traitome/oxo-flow/pull/1626))
- **Web：** 在派生进程环境允许列表中转发 OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES (#1619) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1620](https://github.com/Traitome/oxo-flow/pull/1620))
- **AI：** 提供商客户端初始化失败时返回清理后的错误，而非 panic (#1609) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1618](https://github.com/Traitome/oxo-flow/pull/1618))
- **Web：** 在锁外计算轮询缓存未命中；异步探测进程 (#1610) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1617](https://github.com/Traitome/oxo-flow/pull/1617))
- **Web：** 保持 Landlock pre_exec 不在 fork 后分配内存 (#1608) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1614](https://github.com/Traitome/oxo-flow/pull/1614))
- **AI：** 绝不重试响应体解码失败的 2xx 响应 (#1607) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1613](https://github.com/Traitome/oxo-flow/pull/1613))
- **集群：** 对未包装的规则命令验证 shell 安全性 (#1603) (#1604) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1604](https://github.com/Traitome/oxo-flow/pull/1604))

### 文档 {#documentation_2}

- 记录缺失的环境变量和深度检查术语表条目 (#1612) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1616](https://github.com/Traitome/oxo-flow/pull/1616))

### 功能 {#features_1}

- **环境：** 显式后端优先级与回退，并提供预检和来源记录 (#1605) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1606](https://github.com/Traitome/oxo-flow/pull/1606))

### 性能 {#performance_1}

- **环境：** 在每轮锁/标识计算中缓存环境规范摘要 (#1611) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1615](https://github.com/Traitome/oxo-flow/pull/1615))

## [0.36.1] — 2026-12-17 {#0361-2026-12-17}

### 错误修复 {#bug-fixes_3}

- **集群：** 在 HPC 提交主机上将 Singularity URI 解析为本地 SIF (#1600) (#1602) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1602](https://github.com/Traitome/oxo-flow/pull/1602))
- **集群：** 在集群路径支持生命周期钩子 (#1599) (#1601) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1601](https://github.com/Traitome/oxo-flow/pull/1601))
- **集群：** 展开分组的 SLURM 待处理数组行，并取消失败的数组基作业 (#1595) (#1596) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1596](https://github.com/Traitome/oxo-flow/pull/1596))

### 维护 {#maintenance_1}

- **知识库：** 2026-12-16 自动知识刷新 (#1598) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1598](https://github.com/Traitome/oxo-flow/pull/1598))
- 添加 .mailmap，将维护者身份统一为 wangshx@csu.edu.cn (#1594) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1594](https://github.com/Traitome/oxo-flow/pull/1594))

## [0.36.0] — 2026-12-16 {#0360-2026-12-16}

### 错误修复 {#bug-fixes_4}

- **参考资源：** 为路径迁移证明解析已存储的源路径 (#1588) (#1592) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1592](https://github.com/Traitome/oxo-flow/pull/1592))
- **导入：** 为 --into 原地更新引用表 (#1588) (#1591) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1591](https://github.com/Traitome/oxo-flow/pull/1591))
- **集群：** 将 tmp_dir 导出应用到运行时发现的 output_pattern 使用方 (#1588) (#1590) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1590](https://github.com/Traitome/oxo-flow/pull/1590))
- **集群：** 集群路径上的运行时 output_pattern 发现 (#1581) (#1586) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1586](https://github.com/Traitome/oxo-flow/pull/1586))
- **集群：** 在集群脚本和数组中创建声明的规则日志父目录 (#1582) (#1585) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1585](https://github.com/Traitome/oxo-flow/pull/1585))
- **集群：** 在集群提交之前于提交主机上构建 [[references]] (#1580) (#1584) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1584](https://github.com/Traitome/oxo-flow/pull/1584))

### 文档 {#documentation_3}

- 修正术语表中“已取消作业”条目，以涵盖被信号中断的作业 (#1588) (#1589) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1589](https://github.com/Traitome/oxo-flow/pull/1589))

### 功能 {#features_2}

- 在工作流 [citation] 与 CITATION.cff 之间转换 (#1583) (#1587) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1587](https://github.com/Traitome/oxo-flow/pull/1587))

### 维护 {#maintenance_2}

- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))

### 其他变更 {#other-changes}

- 修复本地 output_pattern 发现失败处理 (#1593) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1593](https://github.com/Traitome/oxo-flow/pull/1593))

## [0.35.1] — 2026-12-14 {#0351-2026-12-14}

### 错误修复 {#bug-fixes_5}

- **集群：** 终止 CANCELLED 状态，并在停滞回退时指出失败规则 (#1577) (#1579) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1579](https://github.com/Traitome/oxo-flow/pull/1579))
- **集群：** 恢复时 when 门禁优先于 force_rules (#1576) (#1578) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1578](https://github.com/Traitome/oxo-flow/pull/1578))

### 维护 {#maintenance_3}

- 在 GitHub 上将 .oxoflow 文件映射为 TOML (#1575) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1575](https://github.com/Traitome/oxo-flow/pull/1575))

## [0.35.0] — 2026-12-11 {#0350-2026-12-11}

### 错误修复 {#bug-fixes_6}

- **审计：** 解决 #1572 证据漂移和配置覆盖注入 (#1573) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1573](https://github.com/Traitome/oxo-flow/pull/1573))
- **运行：** 拒绝有歧义的输出目标，并保留缓存恢复的主机归属 (#1570) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1570](https://github.com/Traitome/oxo-flow/pull/1570))
- **持续集成：** 使依赖策略门禁覆盖整个工作区 (#1568) (#1569) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1569](https://github.com/Traitome/oxo-flow/pull/1569))
- **报告：** 移除虚构的临床类型；修正章节目录 (#1561) (#1563) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1563](https://github.com/Traitome/oxo-flow/pull/1563))

### 文档 {#documentation_4}

- 使 GPU、可复现性和容器摘要声明与代码一致 (#1568) (#1571) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1571](https://github.com/Traitome/oxo-flow/pull/1571))
- 记录可复现性级别及运行时证明边界 (#1566) (#1567) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1567](https://github.com/Traitome/oxo-flow/pull/1567))
- **路线图：** 核实第 1–11 阶段的事实 (#1565) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1565](https://github.com/Traitome/oxo-flow/pull/1565))
- **路线图：** 对齐系统架构 ASCII 图 (#1560) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1560](https://github.com/Traitome/oxo-flow/pull/1560))

### 功能 {#features_3}

- **运行：** -j auto、按输出指定目标、GPU 设备固定、主机来源记录 (#1562) (#1564) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1564](https://github.com/Traitome/oxo-flow/pull/1564))

### 维护 {#maintenance_4}

- **依赖：** 解决 Dependabot 的 css-what 和 glib 警报 (#1574) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1574](https://github.com/Traitome/oxo-flow/pull/1574))

## [0.34.1] — 2026-12-08 {#0341-2026-12-08}

### 错误修复 {#bug-fixes_7}

- **Web：** 接受样本表字段中的内部引号 (#1559) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1559](https://github.com/Traitome/oxo-flow/pull/1559))

## [0.34.0] — 2026-12-08 {#0340-2026-12-08}

### 错误修复 {#bug-fixes_8}

- **Web：** 审计波次——类型化 OpenAPI 请求体、API 参考真实性、聊天路由 (#1556) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1556](https://github.com/Traitome/oxo-flow/pull/1556))
- **Web、核心：** 审计波次——证据诚实性、真实数据扫描、生命周期与诊断一致性 (#1555) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1555](https://github.com/Traitome/oxo-flow/pull/1555))
- **命令行：** 审计波次——status 工作目录、validate/lint 生产者对等性、env check、JSON 契约 (#1129-audit) (#1554) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1554](https://github.com/Traitome/oxo-flow/pull/1554))
- **导入：** Snakemake 运行时/envvars/花括号转义，以及 Nextflow 模块累积 (#1543-#1546) (#1552) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1552](https://github.com/Traitome/oxo-flow/pull/1552))

### 文档 {#documentation_5}

- 发布就绪真相的最终修正与死代码清理 (#1558) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1558](https://github.com/Traitome/oxo-flow/pull/1558))

### 功能 {#features_4}

- **GA4GH：** 完成 WES 1.1.0 的八项操作界面——ListTasks/GetTask 与 RunLog 投影 (#1526) (#1553) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1553](https://github.com/Traitome/oxo-flow/pull/1553))

### 维护 {#maintenance_5}

- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))

### 重构 {#refactoring}

- **Web：** 审计波次——合并重复的分层辅助函数并统一契约来源 (#1557) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1557](https://github.com/Traitome/oxo-flow/pull/1557))

## [0.33.0] — 2026-12-07 {#0330-2026-12-07}

### 错误修复 {#bug-fixes_9}

- **Web：** 在字符边界处保护 dry-run 预览切片 (#1534) (#1538) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1538](https://github.com/Traitome/oxo-flow/pull/1538))
- **核心/Web：** 检查点读取时优先使用 stat 检查普通文件与大小 (OPT-05) (#1521) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1521](https://github.com/Traitome/oxo-flow/pull/1521))
- **持续集成：** 将 CHANGELOG 的 gitleaks 误报加入允许列表 (#1519) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1519](https://github.com/Traitome/oxo-flow/pull/1519))

### 持续集成/持续交付 {#cicd}

- **文档：** 严格 MkDocs 门禁、MD056 lint 范围及 ROADMAP 表格修复 (OPT-16) (#1525) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1525](https://github.com/Traitome/oxo-flow/pull/1525))
- **前端：** 当已提交的 SPA 索引与新构建不一致时使 CI 失败 (OPT-17) (#1524) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1524](https://github.com/Traitome/oxo-flow/pull/1524))

### 文档 {#documentation_6}

- **智能体：** 将 AGENTS.md 缩减 63%，并把参考块移至规范文档 (#1547) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1547](https://github.com/Traitome/oxo-flow/pull/1547))
- **评估：** 实测裁判层冗余、精选契约对照、执行层预注册 (OPT-13 S 范围) (#1541) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1541](https://github.com/Traitome/oxo-flow/pull/1541))
- **评估：** 协调 v3 夹具冻结/审计记录 (OPT-15) (#1539) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1539](https://github.com/Traitome/oxo-flow/pull/1539))
- 在就绪审计中记录 v0.32.0 发布 (#1518) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1518](https://github.com/Traitome/oxo-flow/pull/1518))
- 在首页添加带类型生殖系变异检测画廊卡片 (#1517) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1517](https://github.com/Traitome/oxo-flow/pull/1517))

### 功能 {#features_5}

- **Web：** OPT-20 可选的逐运行 cgroup v2 + uid 隔离（关闭 #1520） (#1551) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1551](https://github.com/Traitome/oxo-flow/pull/1551))
- **评估：** 采集时失败分类与完整性摘要 (OPT-11) (#1542) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1542](https://github.com/Traitome/oxo-flow/pull/1542))
- **Web：** 在运行准入时评估元数据契约 (OPT-08) (#1535) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1535](https://github.com/Traitome/oxo-flow/pull/1535))
- **命令行：** 通过 export-cwl 导出 CWL v1.2 CommandLineTool，对每个不可映射构造硬失败 (#1526 PR3) (#1533) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1533](https://github.com/Traitome/oxo-flow/pull/1533))
- **命令行：** 通过 provenance export-crate 导出 Workflow Run RO-Crate 0.6 (#1526 PR2) (#1532) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1532](https://github.com/Traitome/oxo-flow/pull/1532))
- **Web：** GA4GH WES 1.1.0 服务器界面，第一阶段（六项核心运行操作） (#1530) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1530](https://github.com/Traitome/oxo-flow/pull/1530))

### 其他变更 {#other-changes_1}

- 真实执行扩展测试框架与每周门禁 (OPT-01) (#1522) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1522](https://github.com/Traitome/oxo-flow/pull/1522))

### 性能 {#performance_2}

- **运行：** 为运行结束扫描建立索引式 output_pattern 使用方发现 (OPT-10) (#1540) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1540](https://github.com/Traitome/oxo-flow/pull/1540))
- **核心：** 为 WorkflowConfig::get_rule 建立 O(1) 规则查找索引，并先进行测量 (OPT-09) (#1536) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1536](https://github.com/Traitome/oxo-flow/pull/1536))
- **Web：** 检查点/工作流/DAG 状态的轮询路径解析缓存 (OPT-06) (#1531) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1531](https://github.com/Traitome/oxo-flow/pull/1531))
- **执行：** 逐运行内容哈希记忆化，并在检查点锁外计算来源哈希 (OPT-04) (#1529) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1529](https://github.com/Traitome/oxo-flow/pull/1529))
- **Web：** 除非提供 ?include=tails，否则从轮询状态载荷中省略逐节点日志尾部 (OPT-07) (#1528) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1528](https://github.com/Traitome/oxo-flow/pull/1528))
- **执行：** 检查点写入协议与 WorkflowDag 急切错误修复 (OPT-03) (#1527) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1527](https://github.com/Traitome/oxo-flow/pull/1527))
- **执行：** 以有界内联摘录承载旁路规则日志 (OPT-02) (#1523) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1523](https://github.com/Traitome/oxo-flow/pull/1523))

### 测试 {#testing}

- **导入：** 将转译器语料扩展到 53 个夹具，并记录声明与执行等价性 (OPT-19) (#1550) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1550](https://github.com/Traitome/oxo-flow/pull/1550))
- **评估：** 评分量表对照校准框架、冻结协议及诚实的 INCOMPLETE 校准记录 (OPT-14) (#1549) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1549](https://github.com/Traitome/oxo-flow/pull/1549))
- **集群：** Kind 实机矩阵测试框架与 2026-12-07 审计——PVC、取消对账、崩溃重连、多节点卷 (OPT-18) (#1548) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1548](https://github.com/Traitome/oxo-flow/pull/1548))
- **评估：** 所有实验臂共用一个冻结输出预算与 v3 仅追加披露 (OPT-12) (#1537) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1537](https://github.com/Traitome/oxo-flow/pull/1537))

## [0.32.0] — 2026-12-03 {#0320-2026-12-03}

### 错误修复 {#bug-fixes_10}

- 解决 v0.32.0 全栈审计发现 (#1510) (#1511)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1511](https://github.com/Traitome/oxo-flow/pull/1511))
- **评估：** 为思考型后端和 429 响应控制评分量表评审调用预算 (#1445) (#1509)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1509](https://github.com/Traitome/oxo-flow/pull/1509))
- **命令行：** 在 dry-run --json 计划和 debug 中解析 transform 绑定 (#1472) (#1508)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1508](https://github.com/Traitome/oxo-flow/pull/1508))
- 绑定 transform 阶段的 values 占位符，并阻止未声明的 {values.*} (#1495)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1495](https://github.com/Traitome/oxo-flow/pull/1495))
- 持久化 sample_pattern 域，并报告孤立的完成项（#1493） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1493](https://github.com/Traitome/oxo-flow/pull/1493))
- 对脚本内容计算指纹，并在计划期拒绝缺失脚本（#1489） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1489](https://github.com/Traitome/oxo-flow/pull/1489))
- 如实表达 GPU 资源语义，并为 script/transform 规则增加 W008（引用 #1486 C1/D1/D2/D3）（#1488） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1488](https://github.com/Traitome/oxo-flow/pull/1488))
- **信息：** 在目录中解析 env_group 和 defaults 环境 (#1474)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1474](https://github.com/Traitome/oxo-flow/pull/1474))
- 将扇出绑定传递到 transform map/combine 规则（#1472） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1472](https://github.com/Traitome/oxo-flow/pull/1472))
- 处理 #1463 现场报告发现（F1-F6；F7 推迟）（#1466） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1466](https://github.com/Traitome/oxo-flow/pull/1466))
- 升级 oxo-license 0.1.2 / ed25519-dalek 3，移除 RUSTSEC-2026-0620 忽略项（#1468） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1468](https://github.com/Traitome/oxo-flow/pull/1468))
- 在 oxo-license ed25519 升级前忽略 RUSTSEC-2026-0620（#1467） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1467](https://github.com/Traitome/oxo-flow/pull/1467))
- 使 v2 分析工具与预注册计划一致（#1445 的 L3d）（#1461） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1461](https://github.com/Traitome/oxo-flow/pull/1461))
- 仅反馈阻断性契约发现（#1445 的 L3c）（#1460） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1460](https://github.com/Traitome/oxo-flow/pull/1460))
- 测量生产 API 类型和真实诊断引擎（#1445 的 L1b-3）（#1452） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1452](https://github.com/Traitome/oxo-flow/pull/1452))
- 增加真实 Criterion 回归门禁和源生成清单（#1445 的 L1b-2）（#1451） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1451](https://github.com/Traitome/oxo-flow/pull/1451))
- 在比较基准中测量真实执行（#1445 的 L1b）（#1450） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1450](https://github.com/Traitome/oxo-flow/pull/1450))
- 资源账本测量正确性（#1445 的 L1a）（#1449） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1449](https://github.com/Traitome/oxo-flow/pull/1449))
- **预算：** 使 #1400 终止契约在所有边界上准确 (#1440)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1440](https://github.com/Traitome/oxo-flow/pull/1440))
- **Web：** 在运行重试时验证输出清单 (#1439)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1439](https://github.com/Traitome/oxo-flow/pull/1439))
- **Web：** 在进入终止状态之前持久化 dry-run 预览 (#1438)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1438](https://github.com/Traitome/oxo-flow/pull/1438))
- **Web：** 限制数据库健康等待时间，并清理死亡运行租约 (#1402) (#1435)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1435](https://github.com/Traitome/oxo-flow/pull/1435))
- **恢复：** 在复用已完成规则之前验证已记录的输出清单 (#1436)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1436](https://github.com/Traitome/oxo-flow/pull/1436))
- **恢复：** 重新连接仍在运行的集群作业，而非重新运行 (#1434)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1434](https://github.com/Traitome/oxo-flow/pull/1434))
- **文档：** 在构建时而非通过匿名 API 渲染页头版本/星标数 (#1428)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1428](https://github.com/Traitome/oxo-flow/pull/1428))
- **集群：** 从计算节点可见的路径运行云作业 (#1421)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1421](https://github.com/Traitome/oxo-flow/pull/1421))
- **AI：** 允许仅使用内置工具生成的规则使用 system 环境 (#1420)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1420](https://github.com/Traitome/oxo-flow/pull/1420))
- **Web：** 感知角色的 AI 保存、真实的配置层级、OpenAPI 契约 (#1416)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1416](https://github.com/Traitome/oxo-flow/pull/1416))
- **报告：** 修正账本尝试归属和 CSV 对账契约 (#1418)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1418](https://github.com/Traitome/oxo-flow/pull/1418))
- **AI：** 标明 translate 回退来源，并遵守 OpenAI 最大 token 预算 (#1410)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1410](https://github.com/Traitome/oxo-flow/pull/1410))
- **集群：** 云 CLI 准确性审计——tccli 请求体、GCP 取消、名称上限 (#1406)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1406](https://github.com/Traitome/oxo-flow/pull/1406))
- **AI：** 根据注入的环境快照解析已保存的提供商配置 (#1404)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1404](https://github.com/Traitome/oxo-flow/pull/1404))
- **站点：** 在首页页脚加入 WangLabCSU；去除文档 GitHub 图标重复 (#1393)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1393](https://github.com/Traitome/oxo-flow/pull/1393))
- **文档：** 在每个 PR 上执行 MD032 门禁，并修复导致 main 变红的列表 (#1385)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1385](https://github.com/Traitome/oxo-flow/pull/1385))
- **核心：** expand_inputs 汇集绝不裁剪使用方（计划期 when 跳过） (#1380)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1380](https://github.com/Traitome/oxo-flow/pull/1380))
- **Web：** 返回启动错误，弥合暂存与快照可靠性缺口 (#1375)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1375](https://github.com/Traitome/oxo-flow/pull/1375))
- **文档/审计：** 消除子命令/计数漂移，并加固 JSON/勾选访问 (#1373)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1373](https://github.com/Traitome/oxo-flow/pull/1373))
- **Web：** 使 Landlock 运行沙箱端到端可用 (#1129) (#1374)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1374](https://github.com/Traitome/oxo-flow/pull/1374))
- **来源证明：** 感知覆盖的已解析工作流指纹，并让 verify 重新检查内容摘要 (#1350) (#1361)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1361](https://github.com/Traitome/oxo-flow/pull/1361))
- **运行：** 共享类型准入修复接缝中重复的实现 (#1352) (#1362)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1362](https://github.com/Traitome/oxo-flow/pull/1362))
- **Web：** 预写审计意图行，以及 SQLite/PostgreSQL 准入差分测试框架 (#1359)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1359](https://github.com/Traitome/oxo-flow/pull/1359))
- **导入：** 加固执行等价性测试框架——tomllib 最低版本、NO_ARTIFACTS 判定、手工记录证据标签 (#1349) (#1358)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1358](https://github.com/Traitome/oxo-flow/pull/1358))
- **证据：** 真值集标记门禁、计数漂移、来源差异文档对等性 (#1357)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1357](https://github.com/Traitome/oxo-flow/pull/1357))
- **持续集成：** 基线变红——将 url 升级到 2.5.9 (RUSTSEC-2026-0592)，并重新生成过期 SPA index.html (#1355)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1355](https://github.com/Traitome/oxo-flow/pull/1355))
- **命令行：** 将 BioType 类型准入中止路由到已验证修复 (#1265) (#1280)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1280](https://github.com/Traitome/oxo-flow/pull/1280))
- **Web：** 在规范检查器之前将 config_overrides 应用于准入图 (#1277) (#1279)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1279](https://github.com/Traitome/oxo-flow/pull/1279))
- **核心：** 遵守 [resource_groups] wait = fail (#1346) (#1347)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1347](https://github.com/Traitome/oxo-flow/pull/1347))
- **Web：** 在最终确定拉取的远程运行之前重新验证声明的输出 (#1283)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1283](https://github.com/Traitome/oxo-flow/pull/1283))
- **命令行：** 在集群提交路径拒绝生命周期钩子 (#1340) (#1341)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1341](https://github.com/Traitome/oxo-flow/pull/1341))
- **Web：** 预写审计意图，确保没有变更能在缺少对应行的情况下提交 (#1311) (#1313)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1313](https://github.com/Traitome/oxo-flow/pull/1313))
- **核心：** 将生成的 transform-combine 输入重新类型化为分块输出类型 (#1301)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1301](https://github.com/Traitome/oxo-flow/pull/1301))
- **核心：** 在科学预检类型检查中构建感知配置的 DAG (#1291) (#1293)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1293](https://github.com/Traitome/oxo-flow/pull/1293))
- **Web：** 在运行准入中执行 E005 未定义配置门禁 (#1289) (#1290)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1290](https://github.com/Traitome/oxo-flow/pull/1290))
- **Web：** 持久化远程集群路由，使取消在重启后仍有效 (#1257) (#1267)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1267](https://github.com/Traitome/oxo-flow/pull/1267))
- **AI：** Read_file 指南仅列出可用的注册表工具 (#1259) (#1263)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1263](https://github.com/Traitome/oxo-flow/pull/1263))
- **类型：** 修复 BioType 静默跳过和格式不变性误拒绝 (#1254, #1255) (#1261)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1261](https://github.com/Traitome/oxo-flow/pull/1261))
- **Web：** Web 派生路径上的 RB-01a 环境允许列表与 CPU/PROC rlimits (#1129) (#1241)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1241](https://github.com/Traitome/oxo-flow/pull/1241))
- **Web：** 派生前暂存失败时在 spawn 前失败关闭 (RB-03 / #1131) (#1237)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1237](https://github.com/Traitome/oxo-flow/pull/1237))
- **命令行：** 将参考构建和批处理 shell 路由到 RB-15 环境允许列表 (#1233) (#1236)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1236](https://github.com/Traitome/oxo-flow/pull/1236))
- **Web：** 按运行优先级解析编辑器环境，并增加 W043 空 env_group lint (#1220) (#1232)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1232](https://github.com/Traitome/oxo-flow/pull/1232))
- **Web：** 从已解析工作流派生创建运行计划 (#1152) (#1216)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1216](https://github.com/Traitome/oxo-flow/pull/1216))
- **Web：** 在远程集群运行中转发声明的资源上限 (#1221) (#1231)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1231](https://github.com/Traitome/oxo-flow/pull/1231))
- **Web：** 不可变逐运行工作目录与原子保存流水线准入 (#1130, RB-02) (#1218)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1218](https://github.com/Traitome/oxo-flow/pull/1218))
- **核心：** 如实呈现集群结果——逐元素结算，不伪造退出码 (RB-06, #1132) (#1222)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1222](https://github.com/Traitome/oxo-flow/pull/1222))
- **集群：** 将敏感值移出 HPC 调度器脚本 (#1226) (#1229)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1229](https://github.com/Traitome/oxo-flow/pull/1229))
- **集群：** 将敏感值移出 HPC 调度器脚本 (#1120) (#1227)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1227](https://github.com/Traitome/oxo-flow/pull/1227))
- **Web：** 原子、持久配额状态与强制内存上限 (RB-09, #1133) (#1224)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1224](https://github.com/Traitome/oxo-flow/pull/1224))
- **核心：** 在运行路径遵守 env_group 优先级 (#1210) (#1215)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1215](https://github.com/Traitome/oxo-flow/pull/1215))
- **Web：** 完成 Metro 键盘访问；分组视图只读 (UX-06, #1148) (#1211)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1211](https://github.com/Traitome/oxo-flow/pull/1211))
- **VS Code：** 写入前验证 AI 草稿，诊断未保存缓冲区 (UX-08, #1150) (#1212)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1212](https://github.com/Traitome/oxo-flow/pull/1212))
- **Web：** 将 OAuth state 绑定到发起浏览器 (#1197) (#1213)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1213](https://github.com/Traitome/oxo-flow/pull/1213))
- **命令行：** 应用工作流作用域的 AI 提供商/模型策略，并原子写入模板 (#1207)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1207](https://github.com/Traitome/oxo-flow/pull/1207))
- **Web：** 在监控 DAG 中显示每条规则的真实环境 (UX-07, #1149) (#1209)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1209](https://github.com/Traitome/oxo-flow/pull/1209))
- **核心：** 为敏感路径值保留 docker 绑定挂载 (#1177) (#1204)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1204](https://github.com/Traitome/oxo-flow/pull/1204))
- **AI：** 出站工具出口前要求作出数据发布决策 (#1123) (#1208)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1208](https://github.com/Traitome/oxo-flow/pull/1208))
- **前端：** 仅在差异被接受后应用 AI 生成的工作流输出 (#1147) (#1206)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1206](https://github.com/Traitome/oxo-flow/pull/1206))
- **Web：** 将草稿和聊天状态限定到已登录身份 (UX-02, #1144) (#1203)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1203](https://github.com/Traitome/oxo-flow/pull/1203))
- **AI：** 仅对已批准来源放行通用 MCP bearer token (#1123) (#1205)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1205](https://github.com/Traitome/oxo-flow/pull/1205))
- **Web：** 监控操作改为“原样重试”——不再声称执行修复 (UX-04, #1146) (#1201)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1201](https://github.com/Traitome/oxo-flow/pull/1201))
- **前端：** 拒绝会丢弃高级 TOML 的引导式保存 (#1143) (#1198)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1198](https://github.com/Traitome/oxo-flow/pull/1198))
- **Web：** 将成功登录审计行设为必需 (WEB-15, #1199) (#1202)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1202](https://github.com/Traitome/oxo-flow/pull/1202))
- **Web：** 编辑器验证请求失败时失败关闭 (UX-03, #1145) (#1200)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1200](https://github.com/Traitome/oxo-flow/pull/1200))
- **Web：** 按角色限制 AI 提供商元数据，并明确审计持久性 (WEB-15, #1140) (#1196)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1196](https://github.com/Traitome/oxo-flow/pull/1196))
- **Web：** 将 OAuth state 绑定到提供商与重定向，并执行重定向允许列表 (#1141) (#1195)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1195](https://github.com/Traitome/oxo-flow/pull/1195))
- **Web：** 统一导出的流水线可见性判定 (WEB-13, #1138) (#1193)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1193](https://github.com/Traitome/oxo-flow/pull/1193))
- **Web：** 在路由层证明运行限制器的组合 (#1142) (#1192)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1192](https://github.com/Traitome/oxo-flow/pull/1192))
- **Web：** 乐观并发与原子流水线修订 (#1136) (#1190)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1190](https://github.com/Traitome/oxo-flow/pull/1190))
- **Web：** 限定、约束 DAG 编辑历史，并失败关闭 (#1137) (#1191)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1191](https://github.com/Traitome/oxo-flow/pull/1191))
- **核心：** 对捆绑包和远程拉取执行经过验证的完整归档提取 (#1157) (#1189)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1189](https://github.com/Traitome/oxo-flow/pull/1189))
- **集群：** 提交后清理失败时绝不声称成功 (#1156) (#1188)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1188](https://github.com/Traitome/oxo-flow/pull/1188))
- **核心：** 对退化 scatter/split 域失败关闭 (#1153) (#1184)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1184](https://github.com/Traitome/oxo-flow/pull/1184))
- **命令行、核心：** 证明 conda 系列生命周期运行同一条共享路径 (#1155) (#1183)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1183](https://github.com/Traitome/oxo-flow/pull/1183))
- **AI：** 安全诊断不含 TOML 时执行一轮纠正性代码围栏 (#1187)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1187](https://github.com/Traitome/oxo-flow/pull/1187))
- **核心：** 允许本地 docker/singularity 规则使用容器守护进程环境配置 (#1173) (#1179)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1179](https://github.com/Traitome/oxo-flow/pull/1179))
- **核心：** 在加载路径解析带命名空间的 extends；证明 WF-01 (#1152) (#1178)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1178](https://github.com/Traitome/oxo-flow/pull/1178))
- **核心：** 将敏感值移出容器 argv 和云作业请求体 (#1120) (#1176)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1176](https://github.com/Traitome/oxo-flow/pull/1176))
- **Web：** 隐藏并清理暂存上传临时文件 (#1161) (#1162)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1162](https://github.com/Traitome/oxo-flow/pull/1162))
- **核心：** 通过共享允许列表清除规则 shell 的环境变量 (#1108) (#1113)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1113](https://github.com/Traitome/oxo-flow/pull/1113))
- **Web：** 失败关闭的登出撤销 (#1135) (#1170)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1170](https://github.com/Traitome/oxo-flow/pull/1170))
- **集群：** 由 sacct 页头驱动解析、在集群提交脚本中使用 tmp_dir、更清晰的 report/submit 措辞 (#1126)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1126](https://github.com/Traitome/oxo-flow/pull/1126))
- **命令行：** 为 validate/lint/dry-run 分析和运行恢复归档 AI 会话 (#1125)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1125](https://github.com/Traitome/oxo-flow/pull/1125))
- **Web：** 逐规则 SSE 事件、登录审计归属、限速终止开关 (#1124)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1124](https://github.com/Traitome/oxo-flow/pull/1124))
- **命令行：** 拒绝部分 AI 可恢复补丁，并原子写入修复 (#1121)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1121](https://github.com/Traitome/oxo-flow/pull/1121))
- **命令行：** 拒绝部分 AI 可恢复补丁，并原子写入修复 (#1110) (#1117)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1117](https://github.com/Traitome/oxo-flow/pull/1117))
- **Web：** 上传到临时文件并原子重命名 (#1109) (#1114)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1114](https://github.com/Traitome/oxo-flow/pull/1114))
- **Web：** Resume_run 不得在没有存活进程组时将运行标记为运行中 (#1111) (#1116)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1116](https://github.com/Traitome/oxo-flow/pull/1116))
- **核心：** 报告无类型生产者和构建不完整的 BioType 边 (#1107) (#1118)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1118](https://github.com/Traitome/oxo-flow/pull/1118))
- **Web：** 结果拉取失败后不再将远程运行最终确定为成功 (#1112) (#1119)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1119](https://github.com/Traitome/oxo-flow/pull/1119))

### 文档 {#documentation_7}

- 将 README 研究计划简化为平实文字 (#1516)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1516](https://github.com/Traitome/oxo-flow/pull/1516))
- 整合记录树并改善可读性 (#1515)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1515](https://github.com/Traitome/oxo-flow/pull/1515))
- 解决文档审查活动发现的问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 2026-12-01 刷新后更新知识库示例 (#1500) (#1507)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1507](https://github.com/Traitome/oxo-flow/pull/1507))
- 清理内部标记并改善可读性 (#1485) (#1487)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1487](https://github.com/Traitome/oxo-flow/pull/1487))
- 修正首页 CLI 计数，并对画廊标签/卡片一致性设置门禁 (#1473)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1473](https://github.com/Traitome/oxo-flow/pull/1473))
- 修正无来源的性能声明和非空泛措辞 (L2c of #1445) (#1457)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1457](https://github.com/Traitome/oxo-flow/pull/1457))
- **预注册：** 正式记录 PR-05 预签署状态 (L0 of #1445) (#1448)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1448](https://github.com/Traitome/oxo-flow/pull/1448))
- **审计：** 综合测量/基准基础审计 (#1445) (#1446)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1446](https://github.com/Traitome/oxo-flow/pull/1446))
- **云：** 记录尚未实施的 AWS/GCP 实测活动 (#1433)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1433](https://github.com/Traitome/oxo-flow/pull/1433))
- **审计：** 记录网络命名空间 PostgreSQL 实例对 (#1432)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1432](https://github.com/Traitome/oxo-flow/pull/1432))
- **审计：** 记录幽灵运行的手工恢复 (#1431)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1431](https://github.com/Traitome/oxo-flow/pull/1431))
- **审计：** 记录多用户团队模式 PostgreSQL 探测 (#1430)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1430](https://github.com/Traitome/oxo-flow/pull/1430))
- **审计：** 记录 PostgreSQL 连接耗尽和崩溃探测 (#1429)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1429](https://github.com/Traitome/oxo-flow/pull/1429))
- **审计：** 记录正常 PostgreSQL 重启探测 (#1425)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1425](https://github.com/Traitome/oxo-flow/pull/1425))
- **审计：** 记录单主机 PostgreSQL 分区探测 (#1424)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1424](https://github.com/Traitome/oxo-flow/pull/1424))
- **审计：** 记录双实例 PostgreSQL 准入和审计链冒烟测试 (#1423)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1423](https://github.com/Traitome/oxo-flow/pull/1423))
- 记录最终 tx-ubuntu 部署资格验证 (#1419)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1419](https://github.com/Traitome/oxo-flow/pull/1419))
- **智能体：** 在 #1412 之后修正 AI 消融状态 (#1414)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1414](https://github.com/Traitome/oxo-flow/pull/1414))
- **AI：** 记录实时提供商/配置验证矩阵 (#1413)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1413](https://github.com/Traitome/oxo-flow/pull/1413))
- **审计：** 发布非治理三臂 AI 合成消融 (#1412)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1412](https://github.com/Traitome/oxo-flow/pull/1412))
- 增加机器可检查声明门禁，并修正过期成熟度声明 (#1411)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1411](https://github.com/Traitome/oxo-flow/pull/1411))
- Kubernetes 多节点实测资格验证（双 VM k3s + NFS，#1387） (#1409)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1409](https://github.com/Traitome/oxo-flow/pull/1409))
- **站点：** 在站点页脚链接 WangLabCSU (#1386)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1386](https://github.com/Traitome/oxo-flow/pull/1386))
- 容器中的个人模式需要 --network host (#1384)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1384](https://github.com/Traitome/oxo-flow/pull/1384))
- **资格验证：** 在最终 main 6215a0f7 上重新验证 Linux 波次 (#1381)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1381](https://github.com/Traitome/oxo-flow/pull/1381))
- **资格验证：** 记录来自 tx-ubuntu 的 Linux 第 6 波证据 (#1169) (#1379)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1379](https://github.com/Traitome/oxo-flow/pull/1379))
- **命令行：** 在规范机器可读命令列表中列出 diagnostics (#1356)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1356](https://github.com/Traitome/oxo-flow/pull/1356))
- 修正 Web 运行会跳过终止钩子的过期声明 (#1342) (#1343)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1343](https://github.com/Traitome/oxo-flow/pull/1343))
- **Web：** 删除“执行仅支持 SQLite”的过期文字 (#1296) (#1298)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1298](https://github.com/Traitome/oxo-flow/pull/1298))
- **审计：** 关闭 WF-06 job.sh 秘密泄露行 (#1295) (#1297)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1297](https://github.com/Traitome/oxo-flow/pull/1297))
- **审计：** 将三条过期 RB 账本行从 OPEN 改为 DONE (#1286) (#1287)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1287](https://github.com/Traitome/oxo-flow/pull/1287))
- **审计：** 范围 I/O 暂存测量与 ROADMAP 12.1 翻转 (#1250) (#1253)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1253](https://github.com/Traitome/oxo-flow/pull/1253))
- **审计：** 将 WEB-10 账本行改为已实现且已验证 (#1247) (#1249)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1249](https://github.com/Traitome/oxo-flow/pull/1249))
- **治理：** 为活动 #1163/#1164/#1165/#1166 进行任务 4.0 预注册 (#1167) (#1225)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1225](https://github.com/Traitome/oxo-flow/pull/1225))
- **审计：** 修正 RB-15 退出证据——容器/云尚未加入允许列表 (#1172)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1172](https://github.com/Traitome/oxo-flow/pull/1172))
- **愿景：** 将 BioType 诊断范围扩展到 TYPE-009 (#1127)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1127](https://github.com/Traitome/oxo-flow/pull/1127))
- **审计：** 同步 RB-04A、RB-07、RB-08、RB-11 修复的账本行 (#1160)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1160](https://github.com/Traitome/oxo-flow/pull/1160))
- 研究计划准确性审计——修正 FALSE/PARTIAL 路线图声明，统一模式计数 (#1159)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1159](https://github.com/Traitome/oxo-flow/pull/1159))

### 功能 {#features_6}

- **评估：** v3 活动的评分量表敏感性测试框架 (#1445) (#1506)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1506](https://github.com/Traitome/oxo-flow/pull/1506))
- **科学：** 建议性 BAM M5 参考检查（第 2 波） (#1499)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1499](https://github.com/Traitome/oxo-flow/pull/1499))
- **科学：** 建议性参考命名、计数完整性和数据库加载预检 (#1497)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1497](https://github.com/Traitome/oxo-flow/pull/1497))
- 容量级本地 GPU 并发池 (--max-gpus) (#1492)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1492](https://github.com/Traitome/oxo-flow/pull/1492))
- 面向 v3 留出集的确定性方法契约裁判（d 层） (L4 of #1445) (#1464)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1464](https://github.com/Traitome/oxo-flow/pull/1464))
- **Web：** 本地运行的可选逐运行用户 + PID 命名空间隔离 (#1401) (#1442)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1442](https://github.com/Traitome/oxo-flow/pull/1442))
- **预算：** 在调度器门禁执行声明的 max_cost (#1400) (#1437)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1437](https://github.com/Traitome/oxo-flow/pull/1437))
- **可复现性：** 工作流锁文件与 run --locked (#1399) (#1417)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1417](https://github.com/Traitome/oxo-flow/pull/1417))
- **报告：** 规范化资源与成本核算账本 (#1408)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1408](https://github.com/Traitome/oxo-flow/pull/1408))
- **Kubernetes：** 集群作业的基于镜像环境渲染 (#1388) (#1407)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1407](https://github.com/Traitome/oxo-flow/pull/1407))
- **配置：** 经过验证的队列与元数据契约 (#1368) (#1405)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1405](https://github.com/Traitome/oxo-flow/pull/1405))
- **审计：** 哈希链式、可外部验证的审计记录 (#1372) (#1403)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1403](https://github.com/Traitome/oxo-flow/pull/1403))
- **集群：** Tencent-batch 后端与云 CLI 准确性审计修复 (#1394)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1394](https://github.com/Traitome/oxo-flow/pull/1394))
- **Kubernetes：** [cluster.volume]——多节点集群的共享文件系统渲染 (#1392)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1392](https://github.com/Traitome/oxo-flow/pull/1392))
- **Kubernetes：** 数组命令目录挂载、注册表镜像重写、可选 docker socket 通道 (#1391)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1391](https://github.com/Traitome/oxo-flow/pull/1391))
- **集群：** Kubernetes 实测活动——工作目录挂载、共享取消、运行作用域 Job 名称 (#1158) (#1383)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1383](https://github.com/Traitome/oxo-flow/pull/1383))
- **集群：** 远程拉取后验证已记录的产物闭合性 (#1369) (#1382)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1382](https://github.com/Traitome/oxo-flow/pull/1382))
- **来源证明：** 已签名、可移植的运行证明 (#1370) (#1377)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1377](https://github.com/Traitome/oxo-flow/pull/1377))
- **Web：** 内核 Landlock 运行沙箱——可选的 OS 租户边界 (#1129) (#1367)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1367](https://github.com/Traitome/oxo-flow/pull/1367))
- **自愈：** 跨界面修复连续性——对等测试框架、Web apply-repair 路由、VS Code 命令 (#1364)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1364](https://github.com/Traitome/oxo-flow/pull/1364))
- **转译器：** Export-dsl——具有实测往返的 Nextflow DSL2 发射器 (#1319) (#1363)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1363](https://github.com/Traitome/oxo-flow/pull/1363))
- **命令行：** resume 和 status 的失效安全检查点格式门禁 (#1309) (#1360)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1360](https://github.com/Traitome/oxo-flow/pull/1360))
- **示例：** 实际类型化流水线，演练 [types.*] 契约 (#1272) (#1275)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1275](https://github.com/Traitome/oxo-flow/pull/1275))
- **命令行：** 来源差异——机器可读的双检查点产物哈希差异 (#1321)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1321](https://github.com/Traitome/oxo-flow/pull/1321))
- **来源证明：** 记录工作流内容哈希和脏标记 (#1324) (#1325)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1325](https://github.com/Traitome/oxo-flow/pull/1325))
- **命令行：** 机器可读的 `resume --json`（#1334）（#1335） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1335](https://github.com/Traitome/oxo-flow/pull/1335))
- **导入：** 执行等价性测试框架（诚实边界） (#1300) (#1303)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1303](https://github.com/Traitome/oxo-flow/pull/1303))
- **命令行：** oxo-flow diagnostics list 枚举诊断目录 (#1326) (#1327)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1327](https://github.com/Traitome/oxo-flow/pull/1327))
- **命令行：** 为 `diff` 增加 --json 机器可读模式（#1330）（#1331） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1331](https://github.com/Traitome/oxo-flow/pull/1331))
- **命令行：** 增加机器可读的 `graph --json` DAG 输出（#1344）（#1345） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1345](https://github.com/Traitome/oxo-flow/pull/1345))
- **核心：** 在运行来源证明中记录环境锁标识 (#1274) (#1284)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1284](https://github.com/Traitome/oxo-flow/pull/1284))
- **命令行：** 为 import 增加 --json，输出机器可读翻译判定 (#1333)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1333](https://github.com/Traitome/oxo-flow/pull/1333))
- **格式：** 在诊断中展示合成的 BioTypes coercion_rule (#1322) (#1323)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1323](https://github.com/Traitome/oxo-flow/pull/1323))
- **核心：** 跨检查点格式版本的失效安全恢复 (#1309) (#1310)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1310](https://github.com/Traitome/oxo-flow/pull/1310))
- **命令行：** run --apply-patch 应用经过审查的修复文件 (issue #1302) (#1308)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1308](https://github.com/Traitome/oxo-flow/pull/1308))
- **命令行：** oxo-flow runs gc——检查点引用与年龄门控的运行垃圾回收 (#1228) (#1238)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1238](https://github.com/Traitome/oxo-flow/pull/1238))
- **运行：** 已验证修复循环——应用 AI 修复后执行一次有界验证重跑 (#1164) (#1185)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1185](https://github.com/Traitome/oxo-flow/pull/1185))
- **评估：** 在故障注入测试框架中测量修复应用和验证重跑阶段 (#1164) (#1186)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1186](https://github.com/Traitome/oxo-flow/pull/1186))

### 维护 {#maintenance_6}

- **依赖：** 解决 npm 和桌面锁文件中的 11 个 Dependabot 警报之一部分（10/11） (#1512)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1512](https://github.com/Traitome/oxo-flow/pull/1512))
- **知识库：** 2026-12-01 自动知识刷新 (#1502)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1502](https://github.com/Traitome/oxo-flow/pull/1502))
- 在 frontend-lint 中执行类型检查，并为受保护的生产代码 unwrap 说明原因 (#1491)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1491](https://github.com/Traitome/oxo-flow/pull/1491))
- **依赖：** 在 /frontend 将 @xyflow/react 从 12.12.0 升级到 13.0.3 (#1480)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1480](https://github.com/Traitome/oxo-flow/pull/1480))
- **依赖：** 在 1 个目录中升级 npm-minor-patch 组，共 14 项 (#1479)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1479](https://github.com/Traitome/oxo-flow/pull/1479))
- **依赖：** 在 /frontend 将 d3-dag 从 1.2.2 升级到 2.0.0 (#1481)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1481](https://github.com/Traitome/oxo-flow/pull/1481))
- **依赖：** 升级 cargo-minor-patch 组，共 14 项 (#1482)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1482](https://github.com/Traitome/oxo-flow/pull/1482))
- **依赖：** 将 jsonschema 从 0.60.2 升级到 0.61.2 (#1484)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1484](https://github.com/Traitome/oxo-flow/pull/1484))
- **依赖：** 将 nix 从 0.31.3 升级到 0.32.0 (#1483)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1483](https://github.com/Traitome/oxo-flow/pull/1483))
- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))
- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))
- **研究：** 第 5 波报告来源记录与再生成路径 (#1305) (#1365)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1365](https://github.com/Traitome/oxo-flow/pull/1365))
- **拒绝策略：** 说明理由并忽略 RUSTSEC-2026-0543（chrono 已停止维护） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1115](https://github.com/Traitome/oxo-flow/pull/1115))

### 其他变更 {#other-changes_2}

- **AI：** V3 失败机制、系统化测试计划和发布审计 (#1445) (#1514)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1514](https://github.com/Traitome/oxo-flow/pull/1514))
- **AI：** V3 留出多提供商消融报告与证据 (#1445) (#1513)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1513](https://github.com/Traitome/oxo-flow/pull/1513))
- V3 预注册与分析工具扩展 (L4 of #1445) (#1469)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1469](https://github.com/Traitome/oxo-flow/pull/1469))
- 带确定性方法契约的 V3 留出意图 (L4 of #1445) (#1465)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1465](https://github.com/Traitome/oxo-flow/pull/1465))
- V2 AI 合成消融活动与证据 (L3d of #1445) (#1462)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1462](https://github.com/Traitome/oxo-flow/pull/1462))
- 显式裁判语义与 V2 方法守卫 (L3b of #1445) (#1459)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1459](https://github.com/Traitome/oxo-flow/pull/1459))
- 意图集 V2 与模糊排除报告 (L3a of #1445) (#1458)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1458](https://github.com/Traitome/oxo-flow/pull/1458))
- 按实际运行记录的执行等价性证据与非空泛门禁 (L2b-2b of #1445) (#1456)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1456](https://github.com/Traitome/oxo-flow/pull/1456))
- 提交已应用修复和解释的原始证据 (L2b-2a of #1445) (#1455)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1455](https://github.com/Traitome/oxo-flow/pull/1455))
- 有效单元敏感性与微妙的跨架构对照 (L2a of #1445) (#1453)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1453](https://github.com/Traitome/oxo-flow/pull/1453))
- **评估：** 执行治理式三臂 AI 合成消融 (#1395) (#1447)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1447](https://github.com/Traitome/oxo-flow/pull/1447))
- **来源证明：** 治理式原生 x86_64 与 aarch64 复现活动 (#1397) (#1444)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1444](https://github.com/Traitome/oxo-flow/pull/1444))
- **生物类型：** 治理式真值集活动与 tau_FA 决策 (#1396) (#1443)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1443](https://github.com/Traitome/oxo-flow/pull/1443))
- **转译器：** 真实世界导入执行等价性语料 (#1398) (#1441)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1441](https://github.com/Traitome/oxo-flow/pull/1441))
- **执行等价性：** 逐运行引擎版本、峰值 RSS、块 I/O 与持久原始记录 (#1304) (#1366)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1366](https://github.com/Traitome/oxo-flow/pull/1366))
- **来源证明：** 容器摘要跨架构复现测量 (#1166) (#1271)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1271](https://github.com/Traitome/oxo-flow/pull/1271))
- **环境：** 为 env list 和 env check 增加机器可读 --json (#1336) (#1337)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1337](https://github.com/Traitome/oxo-flow/pull/1337))
- **深度检查：** 验证 [[reference_db]] 声明的校验和 (D006) (#1338) (#1339)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1339](https://github.com/Traitome/oxo-flow/pull/1339))
- **账本：** 第 5 波脚本/数据来源与可复现再生成 (#1305) (#1307)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1307](https://github.com/Traitome/oxo-flow/pull/1307))
- 首个执行等价性三元组 (#1304) (#1306)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1306](https://github.com/Traitome/oxo-flow/pull/1306))
- 审计轮次：AI 提供商 P1 修复、OpenAPI 门禁加固、文档/专业性清理 (#1269)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1269](https://github.com/Traitome/oxo-flow/pull/1269))
- 智能体波次独立复核（PR #1216-#1266）：1 个 P1 挂起、5 个 P2、文档诚实性 (#1268)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1268](https://github.com/Traitome/oxo-flow/pull/1268))
- **运行：** 暂停/恢复运行转换使用比较并设置 (#1256) (#1260)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1260](https://github.com/Traitome/oxo-flow/pull/1260))
- **重入：** 混合重入的队列重放与崩溃矩阵证据 (#1245) (#1248)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1248](https://github.com/Traitome/oxo-flow/pull/1248))
- **科学预检：** 51 条规则来源目录、对抗夹具与延迟 (#1244) (#1246)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1246](https://github.com/Traitome/oxo-flow/pull/1246))
- **转译器：** 首个导入声明等价性实测语料 (#1165) (#1243)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1243](https://github.com/Traitome/oxo-flow/pull/1243))
- **生物类型：** 类型检查器首个实测真值集 (#1163) (#1242)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1242](https://github.com/Traitome/oxo-flow/pull/1242))
- **来源证明：** 首次跨架构复现测量 (#1166) (#1240)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1240](https://github.com/Traitome/oxo-flow/pull/1240))
- V0.32.0 发布审计：修复红色门禁与 10 项正确性/一致性发现 (#1230)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1230](https://github.com/Traitome/oxo-flow/pull/1230))
- **环境：** 记录并固定环境设置所接受的环境变量风险 (#1174) (#1180)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1180](https://github.com/Traitome/oxo-flow/pull/1180))

### 重构 {#refactoring_1}

- **命令行：** 拆分集群命令分发 (#1490) (#1505)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1505](https://github.com/Traitome/oxo-flow/pull/1505))
- **核心：** 拆分集群驱动 run_inner (#1490) (#1504)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1504](https://github.com/Traitome/oxo-flow/pull/1504))
- **命令行：** 将主分发拆分为模块 (#1490) (#1503)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1503](https://github.com/Traitome/oxo-flow/pull/1503))
- **存储：** 在 SQLite 与 PostgreSQL 之间共享运行生命周期 SQL (#1501)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1501](https://github.com/Traitome/oxo-flow/pull/1501))
- **格式：** 将诊断系列拆分为模块 (#1498)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1498](https://github.com/Traitome/oxo-flow/pull/1498))
- **运行：** 将 run_command_inner 拆分为 preflight/execute/settle (#1496)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1496](https://github.com/Traitome/oxo-flow/pull/1496))
- **前端：** 提取报告和编辑器会话钩子 (#1494)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1494](https://github.com/Traitome/oxo-flow/pull/1494))
- **类型：** 统一 TYPE-* 诊断代码来源 (#1328) (#1329)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1329](https://github.com/Traitome/oxo-flow/pull/1329))

### 测试 {#testing_1}

- 在崩溃矩阵恢复中等待工作目录锁 (#1478)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1478](https://github.com/Traitome/oxo-flow/pull/1478))
- 使治理式研究决策可由 CI 复现 (L2b-1 of #1445) (#1454)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1454](https://github.com/Traitome/oxo-flow/pull/1454))
- **集群：** 通过共享卷演练云数组 (#1422)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1422](https://github.com/Traitome/oxo-flow/pull/1422))
- **命令行：** 在整个慢主机窗口内保持 AI 策略桩存活 (#1376)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1376](https://github.com/Traitome/oxo-flow/pull/1376))
- **导入：** 真实世界导入语料夹具与实测真值表 (#1273) (#1276)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1276](https://github.com/Traitome/oxo-flow/pull/1276))
- **评估：** 扩展自愈循环的留出可修复故障类别 (#1278) (#1281)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1281](https://github.com/Traitome/oxo-flow/pull/1281))
- **评估：** 接入预注册三臂消融测试框架 (#1315) (#1318)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1318](https://github.com/Traitome/oxo-flow/pull/1318))
- **诊断：** 31 个运行时模式的语料规模 FP/FN 测量 (#1316) (#1317)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1317](https://github.com/Traitome/oxo-flow/pull/1317))
- **Web：** 断言 SQLite 与 PostgreSQL 准入守卫对等 (#1312) (#1314)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1314](https://github.com/Traitome/oxo-flow/pull/1314))
- **类型：** 驱动 gff3/h5ad/rds/parquet/tsv 与 transform/include 边 (#1292) (#1294)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1294](https://github.com/Traitome/oxo-flow/pull/1294))
- **核心：** 失败关闭的 include 策略矩阵与本地路径包含门禁 (#1285) (#1288)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1288](https://github.com/Traitome/oxo-flow/pull/1288))
- **类型：** 将 BioType 真值集扩展到 42 个案例 (#1163) (#1270)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1270](https://github.com/Traitome/oxo-flow/pull/1270))
- **核心：** 路由秘密的全树可恢复性测试 (#1266)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1266](https://github.com/Traitome/oxo-flow/pull/1266))
- **类型：** 评分真值集诊断代码列，而不仅仅是判定 (#1262) (#1264)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1264](https://github.com/Traitome/oxo-flow/pull/1264))
- **Web：** 测量 PostgreSQL 运行账本并发、崩溃恢复、实例共享 (#1251) (#1252)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1252](https://github.com/Traitome/oxo-flow/pull/1252))
- **界面：** 画布/编辑器 axe 覆盖与 Windows 桌面决策 (UX-09, #1223) (#1239)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1239](https://github.com/Traitome/oxo-flow/pull/1239))
- **捆绑包：** 固定 manifest files[].path 穿越拒绝测试 (#1234) (#1235)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1235](https://github.com/Traitome/oxo-flow/pull/1235))
- **界面：** 移动/WCAG/Metro 覆盖与桌面生命周期门禁 (UX-09, #1151) (#1217)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1217](https://github.com/Traitome/oxo-flow/pull/1217))
- **命令行：** 断言 AI-09 降级原因，而非 #1122 前的文字 (#1219)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1219](https://github.com/Traitome/oxo-flow/pull/1219))
- **评估：** 夹具契约清单与过期 s04 种子修复 (ledger wave 4, #1168) (#1214)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1214](https://github.com/Traitome/oxo-flow/pull/1214))
- **Web：** 证明 401 下载会显示错误而非保存空文件 (WEB-14, #1139) (#1194)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1194](https://github.com/Traitome/oxo-flow/pull/1194))
- **核心：** 证明 transform 生成的规则保留每个 Rule 字段 (#1154) (#1182)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1182](https://github.com/Traitome/oxo-flow/pull/1182))
- **核心：** 固定云分发环境边界 (#1171) (#1181)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1181](https://github.com/Traitome/oxo-flow/pull/1181))
- **Web：** Stage_user_inputs 测试遵循防碰撞临时标记 (#1175)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1175](https://github.com/Traitome/oxo-flow/pull/1175))

## [0.31.0] — 2026-11-17 {#0310-2026-11-17}

### 错误修复 {#bug-fixes_11}

- **导入：** 拒绝会冲突的混合通配符/常量输出 (#1106)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1106](https://github.com/Traitome/oxo-flow/pull/1106))
- **集群：** status 无法解析运行目录时绝不 panic (#1103)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1103](https://github.com/Traitome/oxo-flow/pull/1103))
- **集群：** 中断时以 128+signum 退出；暴露校验和任务 panic (#1102)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1102](https://github.com/Traitome/oxo-flow/pull/1102))
- **Web：** 智能体验证器遵守现代资源/环境语法 (#1098)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1098](https://github.com/Traitome/oxo-flow/pull/1098))
- **集群：** 在 run --profile 路径遵守 --keep-going (issue #1093 F2b) (#1099)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1099](https://github.com/Traitome/oxo-flow/pull/1099))
- **核心：** 覆盖重入失败的结算钩子，以及 #1083 文档和对等性固定测试 (#1091)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1091](https://github.com/Traitome/oxo-flow/pull/1091))
- **集群：** 重新排队中断规则，并在作业结算时合并完成记录 (#1087)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1087](https://github.com/Traitome/oxo-flow/pull/1087))

### 持续集成/持续交付 {#cicd_1}

- 修复 AppImage AppStream 验证，并增加发布恢复输入 (#1082)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1082](https://github.com/Traitome/oxo-flow/pull/1082))

### 文档 {#documentation_8}

- 删除内部活动细节，收紧科学叙事 (#1097)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1097](https://github.com/Traitome/oxo-flow/pull/1097))
- 验证并 sharpen 科学/产品叙事 (#1094)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1094](https://github.com/Traitome/oxo-flow/pull/1094))
- **集群：** 修正 --keep-going 指南，并增加集群参数界面 (issue #1093 F2a/F3) (#1095)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1095](https://github.com/Traitome/oxo-flow/pull/1095))
- **集群：** 收紧 #1083 合并语义（Skipped 记录绝不合并） (#1092)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1092](https://github.com/Traitome/oxo-flow/pull/1092))

### 功能 {#features_7}

- **Web：** 在 /api/data/analyze 中填充 paired_with (#1104)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1104](https://github.com/Traitome/oxo-flow/pull/1104))
- **导入：** 加固 Nextflow/Snakemake 翻译，并增加迁移指南 (#1100)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1100](https://github.com/Traitome/oxo-flow/pull/1100))
- **Web：** 在创建运行界面暴露 --keep-going (#1101)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1101](https://github.com/Traitome/oxo-flow/pull/1101))
- **集群：** 在 run --profile 路径遵守 --provenance (issue #1093 F1) (#1096)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1096](https://github.com/Traitome/oxo-flow/pull/1096))
- **引擎：** 增加 [engine] dispatch_order，用于样本感知的分发平局处理 (#1090)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1090](https://github.com/Traitome/oxo-flow/pull/1090))
- **集群：** 使 status/logs 感知运行，并增加 JSON 和日志回退 (#1088)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1088](https://github.com/Traitome/oxo-flow/pull/1088))

### 维护 {#maintenance_7}

- **知识库：** 2026-11-16 自动知识刷新 (#1086)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1086](https://github.com/Traitome/oxo-flow/pull/1086))
- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))

### 重构 {#refactoring_2}

- **Web：** 删除死掉的 AI 编排路径 (#1105)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1105](https://github.com/Traitome/oxo-flow/pull/1105))

## [0.30.1] — 2026-11-15 {#0301-2026-11-15}

### 错误修复 {#bug-fixes_12}

- 解决 #1078 可用性报告（占位符门禁、W041、wait、检查点） (#1079)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1079](https://github.com/Traitome/oxo-flow/pull/1079))

### 持续集成/持续交付 {#cicd_2}

- 将锁文件注册表 URL 规范化为 registry.npmjs.org (#1077)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1077](https://github.com/Traitome/oxo-flow/pull/1077))
- 修复可操作的 CI 警告和开发依赖安全建议 (#1076)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1076](https://github.com/Traitome/oxo-flow/pull/1076))

### 功能 {#features_8}

- 增加 CPU 超额订阅守卫和本地资源预算 (#1080) (#1081)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1081](https://github.com/Traitome/oxo-flow/pull/1081))

## [0.30.0] — 2026-11-09 {#0300-2026-11-09}

### 错误修复 {#bug-fixes_13}

- 注册 Azure Blob 后端（#1069），并对判定为 false 的使用方跳过零输入守卫（#1070）（#1074） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1074](https://github.com/Traitome/oxo-flow/pull/1074))
- 改写 --quiet 帮助文字以匹配实际行为 (#1066) (#1067)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1067](https://github.com/Traitome/oxo-flow/pull/1067))

### 文档 {#documentation_9}

- 在远程清单条目术语表和 rustdoc 中加入 az:// (#1069 follow-up) (#1075)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1075](https://github.com/Traitome/oxo-flow/pull/1075))
- 在 Community 行首部增加社区站点徽章 (#1072)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1072](https://github.com/Traitome/oxo-flow/pull/1072))
- 审计修复波次——指南、schema、SKILL、README、CLI 帮助中的 22 项已验证修正 (#1071)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1071](https://github.com/Traitome/oxo-flow/pull/1071))

### 维护 {#maintenance_8}

- **徽章：** 刷新 ghcr 拉取量徽章 ([@github-actions[bot]](https://github.com/github-actions[bot]))
- 在 sqlx 发布前说明理由并忽略 RUSTSEC-2026-0459 (#1073)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1073](https://github.com/Traitome/oxo-flow/pull/1073))

## [0.29.1] — 2026-11-08 {#0291-2026-11-08}

### 错误修复 {#bug-fixes_14}

- 刷新徽章时重试包页面获取 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_10}

- 可读性与徽章波次——对照二进制验证的文档修复 (#1065)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1065](https://github.com/Traitome/oxo-flow/pull/1065))
- 为 README 增加 docker/open-vsx/贡献者徽章 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在首页和文档页脚增加 busuanzi 访问统计 (#1064)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1064](https://github.com/Traitome/oxo-flow/pull/1064))

### 功能 {#features_9}

- 增加自动更新的 ghcr 拉取量徽章 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.29.0] — 2026-11-08 {#0290-2026-11-08}

### 错误修复 {#bug-fixes_15}

- 精确的 Webhook 订阅、MCP token 映射/会话恢复、OAuth 重定向对齐 (#1062)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1062](https://github.com/Traitome/oxo-flow/pull/1062))
- AI 网关 5xx 错误指出可能原因，而非仅显示解析失败 (#1060)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1060](https://github.com/Traitome/oxo-flow/pull/1060))
- 规范化环境路径、Docker 守护进程提示、重试计划完整性、超时归档 (#1059)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1059](https://github.com/Traitome/oxo-flow/pull/1059))
- 超时契约保持 (504)、成功归档、重试计划对齐和第二轮审查文档 (Part of #1040) (#1056)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1056](https://github.com/Traitome/oxo-flow/pull/1056))
- 断开损坏的环境存储链接，并捕获环境初始化失败 (Part of #1040) (#1057)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1057](https://github.com/Traitome/oxo-flow/pull/1057))
- 导入如实解析 Nextflow 管道/连接形式；validate 与 JSON 错误对齐 (Part of #1040) (#1055)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1055](https://github.com/Traitome/oxo-flow/pull/1055))
- 增加 OXO_FLOW_AI_CONFIG 覆盖，并使测试隔离真实 $HOME (#1054)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1054](https://github.com/Traitome/oxo-flow/pull/1054))
- 环境预检与运行解析一致，并拒绝空 conda 环境 (#1053)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1053](https://github.com/Traitome/oxo-flow/pull/1053))
- validate 报告 SCI-AGG-RACE；运行节点携带 started_at/duration_ms (#1050)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1050](https://github.com/Traitome/oxo-flow/pull/1050))
- 可重放重试请求体、如实用量标签，以及 Web AI JSON 端点总超时 (#1051)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1051](https://github.com/Traitome/oxo-flow/pull/1051))
- 前端润色——加载时 DAG 自适应、活动运行徽章、预览噪声、有效 AI 模型 (Part of #1040) (#1049)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1049](https://github.com/Traitome/oxo-flow/pull/1049))
- 开发模式管理员登录符合文档契约；venv 容忍缺失的 requirements.txt (#1047)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1047](https://github.com/Traitome/oxo-flow/pull/1047))
- 在配置更新和探测端点保持显式禁用 AI 固定值 (#1044)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1044](https://github.com/Traitome/oxo-flow/pull/1044))
- 聊天流通过进度事件和崩溃安全归档挺过提供商停滞 (#1046)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1046](https://github.com/Traitome/oxo-flow/pull/1046))
- 导入捕获 Nextflow script 块、如实映射输入，并拒绝空 shell 工作流（E022/W040） (#1045)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1045](https://github.com/Traitome/oxo-flow/pull/1045))
- 分离远程 HPC 启动、使取消终止远程作业、保留 ssh 密钥材料 (#1043)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1043](https://github.com/Traitome/oxo-flow/pull/1043))
- **Web：** 关闭剩余 Web 模式测试发现 (#1042)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1042](https://github.com/Traitome/oxo-flow/pull/1042))
- 针对持久化配置固定显式禁用的 AI 提供商 (#1037)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1037](https://github.com/Traitome/oxo-flow/pull/1037))
- 重试遵守 will_skip 承诺（将 --rerun 映射为 skip_succeeded） (#1038)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1038](https://github.com/Traitome/oxo-flow/pull/1038))
- 从落地页清除内部 issue ID，并对用户可见界面设置门禁 (#1035)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1035](https://github.com/Traitome/oxo-flow/pull/1035))
- 通过 Put Block List 流式上传 Azure（解除 256 MiB 上限，O(1) 内存） (#1029)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1029](https://github.com/Traitome/oxo-flow/pull/1029))
- 转义 venv/pixi/singularity 后端 shell 命令中客户端控制的路径 (#1028)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1028](https://github.com/Traitome/oxo-flow/pull/1028))
- W008 lint 镜像 resolve_environment 继承链 (#1027)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1027](https://github.com/Traitome/oxo-flow/pull/1027))
- --from-rule 重新执行下游闭包，而非上游 (#1026)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1026](https://github.com/Traitome/oxo-flow/pull/1026))
- 赢得工作目录声明之后才暂存运行文件 (#1030)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1030](https://github.com/Traitome/oxo-flow/pull/1030))
- 解决 #1015 代码库审计的全部 44 项发现 (#1023)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1023](https://github.com/Traitome/oxo-flow/pull/1023))

### 文档 {#documentation_11}

- 将 oxo-flow 定位为人与智能体共用同一引擎 (#1061)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1061](https://github.com/Traitome/oxo-flow/pull/1061))
- 修复发布审计卫生问题 (#1058)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1058](https://github.com/Traitome/oxo-flow/pull/1058))
- 将 AI 智能体绑定到数据安全和工作区纪律契约 (#1039)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1039](https://github.com/Traitome/oxo-flow/pull/1039))
- 用可验证的可复现性替换首页“从第一性原理”声明 (#1036)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1036](https://github.com/Traitome/oxo-flow/pull/1036))
- 修复预发布交叉检查发现的 12 项文档与代码漂移 (#1033)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1033](https://github.com/Traitome/oxo-flow/pull/1033))
- values_from 要求配置键在验证时已声明 (#1031)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1031](https://github.com/Traitome/oxo-flow/pull/1031))
- 删除内部 issue 引用、链接诊断代码、清理 schema/config 残留 (#1014)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1014](https://github.com/Traitome/oxo-flow/pull/1014))
- **落地页：** GitHub Pages 站点动效润色 (#1012)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1012](https://github.com/Traitome/oxo-flow/pull/1012))

### 功能 {#features_10}

- 路由聊天意图——非流水线消息返回对话回复而非流水线 (Part of #1040) (#1052)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1052](https://github.com/Traitome/oxo-flow/pull/1052))
- 通过 oxo-flow agent-docs 和 init --agent 搭建智能体文档 (#1041)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1041](https://github.com/Traitome/oxo-flow/pull/1041))
- W039 lint 标记无法识别的点分占位符命名空间 (#1032)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1032](https://github.com/Traitome/oxo-flow/pull/1032))
- 过期 pixi.lock 优雅回退，并披露可复现性降级 (#1011) (#1025)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1025](https://github.com/Traitome/oxo-flow/pull/1025))
- Web 层的已解析工作流 BioType 准入 (issue #1018) (#1024)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1024](https://github.com/Traitome/oxo-flow/pull/1024))
- Azure Blob Storage 后端 (issue #1020) (#1022)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1022](https://github.com/Traitome/oxo-flow/pull/1022))
- --from-rule 下游闭包重新运行 (issue #1017) (#1021)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1021](https://github.com/Traitome/oxo-flow/pull/1021))
- 实现文档中标记为尚未实现的行为 (#1013) (#1016)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1016](https://github.com/Traitome/oxo-flow/pull/1016))
- 工业科学路线图——引擎加固、Web/PG 对齐、AI 加固、评估金标准、文档 (#997)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#997](https://github.com/Traitome/oxo-flow/pull/997))

### 测试 {#testing_2}

- 在 bearerFormat 门禁向 spec_json 传递服务模式 (main is red after #1042×#1043 merge) (#1048)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1048](https://github.com/Traitome/oxo-flow/pull/1048))
- 守护已移除命令的迁移提示以非零退出 (#1034)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1034](https://github.com/Traitome/oxo-flow/pull/1034))

## [0.28.0] — 2026-11-02 {#0280-2026-11-02}

### 错误修复 {#bug-fixes_16}

- **依赖：** 将 libc 升级到 0.2.191 以解除 musl 构建阻塞 (#1006)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1006](https://github.com/Traitome/oxo-flow/pull/1006))
- **核心：** 系统内存未知时跳过内存容量警告 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_12}

- **首页：** 润色遥测指标卡、UI 对比度和 DeepWiki 徽章 (#1001)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1001](https://github.com/Traitome/oxo-flow/pull/1001))
- 使 README 和指南与第一性原理哲学及 v0.27 能力一致 (#999)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#999](https://github.com/Traitome/oxo-flow/pull/999))

### 功能 {#features_11}

- **评估：** 证据绑定金标准验证与建议性 AI 裁判 (#172) (#1000)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1000](https://github.com/Traitome/oxo-flow/pull/1000))
- **命令行：** 增加 `knowledge` 子命令，并在 `info` 中加入 bioconda 注释（#1010） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1010](https://github.com/Traitome/oxo-flow/pull/1010))

### 维护 {#maintenance_9}

- **知识库：** 2026-11-01 自动知识刷新 (#1008)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#1008](https://github.com/Traitome/oxo-flow/pull/1008))
- **依赖：** 将 sysinfo 从 0.39.6 升级到 0.40.0 (#1005)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1005](https://github.com/Traitome/oxo-flow/pull/1005))
- **依赖：** 升级 cargo-minor-patch 组，共 7 项 (#1004)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1004](https://github.com/Traitome/oxo-flow/pull/1004))
- **依赖：** 在 /frontend 升级 npm-minor-patch 组，共 14 项 (#1003)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1003](https://github.com/Traitome/oxo-flow/pull/1003))
- **依赖：** 在 actions 组将 dorny/paths-filter 从 3 升级到 4 (#1002)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#1002](https://github.com/Traitome/oxo-flow/pull/1002))

## [0.27.0] — 2026-10-31 {#0270-2026-10-31}

### 错误修复 {#bug-fixes_17}

- 将修补后的 TOML 传入检查器重命名；同步 dag-edit-api 回滚措辞 (#998)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#998](https://github.com/Traitome/oxo-flow/pull/998))
- #989 审计第 1 波——日志捕获、模板 schema、解释器加固、移除 panic (#991)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#991](https://github.com/Traitome/oxo-flow/pull/991))

### 文档 {#documentation_13}

- 记录规范表中缺失的 9 个环境变量 (#989 wave 2) (#994)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#994](https://github.com/Traitome/oxo-flow/pull/994))
- **superpowers：** 修复计划和规范中的 MD032 列表周围空行 (#993)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#993](https://github.com/Traitome/oxo-flow/pull/993))
- **首页：** 润色首页准确性和 UX (#992)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#992](https://github.com/Traitome/oxo-flow/pull/992))
- 重新设计 GitHub Pages 首页 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_12}

- 工业级实时 DAG 编辑与弹性 AI 提供商重试 (#996)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#996](https://github.com/Traitome/oxo-flow/pull/996))
- **Web：** 全面改版 Metro-DAG Studio UI，覆盖完整 5 阶段工作流生命周期 (#990)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#990](https://github.com/Traitome/oxo-flow/pull/990))

### 其他变更 {#other-changes_3}

- 将虚构的负面工具 tool-047/048 重命名，以消除 KB token 重叠 (#989 wave 2c) (#995)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#995](https://github.com/Traitome/oxo-flow/pull/995))

## [0.26.0] — 2026-10-30 {#0260-2026-10-30}

### 错误修复 {#bug-fixes_18}

- **命令行：** 使测试夹具路径与 cwd 无关；共享一个 CWD 锁 (#982 P1-1) (#985)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#985](https://github.com/Traitome/oxo-flow/pull/985))
- **核心：** 解除 container/webhook/report/cluster 功能门控；CI 特性检查 (#982 P1-2) (#984)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#984](https://github.com/Traitome/oxo-flow/pull/984))
- **诊断：** 在 validate 中呈现 W024；去重运行时占位符警告；修复 W008 提示和 E017 措辞 (#973 F6+F7) (#983)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#983](https://github.com/Traitome/oxo-flow/pull/983))
- **命令行：** 将 env gc 年龄门槛提高到 90 天；移除运行后缓存老化 (#975 #974) (#980)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#980](https://github.com/Traitome/oxo-flow/pull/980))
- **Schema：** 接受画廊记录的 scatter/expand/config 形式 (#973 F5) (#979)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#979](https://github.com/Traitome/oxo-flow/pull/979))
- **Web：** 逐资源 SPA 完整性检查与按状态条件缓存资源 (#973 F1+F2) (#977)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#977](https://github.com/Traitome/oxo-flow/pull/977))

### 文档 {#documentation_14}

- 修复 SECURITY 支持表、Marketplace 说明、CHANGELOG 双重链接 (#982 P2-3/4/5) (#986)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#986](https://github.com/Traitome/oxo-flow/pull/986))
- 修复 workflow-format 字段表；删除虚假的 verify-data -q (#973 F3+F4) (#981)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#981](https://github.com/Traitome/oxo-flow/pull/981))

### 功能 {#features_13}

- **AI：** Lookup_doc 工具——按需提供内嵌 SKILL.md 文档 (#982 P3-11) (#988)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#988](https://github.com/Traitome/oxo-flow/pull/988))
- **Web：** 用于会话生命周期的 OXO_FLOW_SESSION_TTL_HOURS 环境变量 (#976) (#978)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#978](https://github.com/Traitome/oxo-flow/pull/978))

### 维护 {#maintenance_10}

- 来自 v0.25.0 审计的 P3 卫生批处理 (#982 items 6/7/10/12) (#987)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#987](https://github.com/Traitome/oxo-flow/pull/987))

## [0.25.0] — 2026-10-29 {#0250-2026-10-29}

### 错误修复 {#bug-fixes_19}

- **AI：** 将 DeepSeek prompt_cache_hit_tokens 解析到用量 cache_read_tokens (#972)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#972](https://github.com/Traitome/oxo-flow/pull/972))
- **依赖：** 解决 RUSTSEC-2026-0387——sigv4a 迁移到 crypto-bigint 0.7.10 (#901) (#971)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#971](https://github.com/Traitome/oxo-flow/pull/971))
- **AI：** 恢复路径归档复用 archive_before_modify（0600 + 清理） (#968)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#968](https://github.com/Traitome/oxo-flow/pull/968))
- **AI：** MCP 协议协商、structuredContent、单调 ID、bearer 认证 (#948 P3-7) (#966)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#966](https://github.com/Traitome/oxo-flow/pull/966))
- **评估：** 停止从 shell rc 收集凭据；固定生成温度 (#948 P3-12) (#963)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#963](https://github.com/Traitome/oxo-flow/pull/963))
- **AI：** 清理并限制 ai_archive 权限；增加 register_tool (#948 P3-10, P3-11) (#962)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#962](https://github.com/Traitome/oxo-flow/pull/962))
- **AI：** 将 Anthropic 缓存 token 并入用量核算 (#948 P3-4) (#960)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#960](https://github.com/Traitome/oxo-flow/pull/960))
- **AI：** 在会话调试中脱敏 api_key，并对紧凑 jsonl 归档去重 (#948 P3-8, P3-9) (#961)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#961](https://github.com/Traitome/oxo-flow/pull/961))
- **AI：** 解析 Ollama 工具调用和 token 用量，而非丢弃 (#948 P3-3) (#959)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#959](https://github.com/Traitome/oxo-flow/pull/959))
- **Web：** 通过符合 CSP 的 meta 标签交付 SPA 挂载前缀，并加固 AES 密钥 (#948 P3-2) (#956)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#956](https://github.com/Traitome/oxo-flow/pull/956))
- **Web：** 停止在 500 详情中泄露内部错误文本 (#948 P3-1) (#955)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#955](https://github.com/Traitome/oxo-flow/pull/955))
- **评估：** 将 frontier 最小臂重命名为 naive-prompt (#948 P2-4) (#952)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#952](https://github.com/Traitome/oxo-flow/pull/952))
- **AI：** 固定 MCP 端点 DNS，并将 read_file 限制为 256 KiB (#948 cluster 1) (#950)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#950](https://github.com/Traitome/oxo-flow/pull/950))
- **命令行：** verify-data 报告不可读子目录，删除死掉的 deep_check_command (#938) (#946)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#946](https://github.com/Traitome/oxo-flow/pull/946))
- **Web：** GitHub OAuth 身份获取在 /user 响应格式错误时失败关闭 (#944) (#945)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#945](https://github.com/Traitome/oxo-flow/pull/945))
- **Web：** #924 审查小问题——拒绝 unknown ORCID ID、记录 OAuth 503、合并 now_iso (#943)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#943](https://github.com/Traitome/oxo-flow/pull/943))
- **核心：** 感知符号链接的输入清单、逐文件漂移差异和首次发现符号链接通知 (#926 P0) (#934)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#934](https://github.com/Traitome/oxo-flow/pull/934))
- **核心：** expand_inputs 删除过滤器遵循实时生产者；零输入使用方在计划期失败 (#931) (#933)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#933](https://github.com/Traitome/oxo-flow/pull/933))
- **Web：** 400 不产生幽灵行；重试重放配置覆盖 (#930 NIT-3/NIT-8) (#932)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#932](https://github.com/Traitome/oxo-flow/pull/932))
- **核心：** 终止 StoreKind::in_tree_path 中的相对规范解析 (#928) (#929)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#929](https://github.com/Traitome/oxo-flow/pull/929))
- **核心：** 配置展开的 expand_inputs 删除过滤器和预烘焙来源证明 (#927)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#927](https://github.com/Traitome/oxo-flow/pull/927))
- **计划：** 感知 when 的 --module 闭包，以及互补 when 门禁的 -t 预检门禁 (#915) (#925)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#925](https://github.com/Traitome/oxo-flow/pull/925))
- **Web：** OAuth 显示名称冲突去重——第二个同名 ORCID 账户保留可用会话 (#924)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#924](https://github.com/Traitome/oxo-flow/pull/924))
- **Web：** #914 审查小问题——类型化 TicketResponse schema 与 run_started 用户名传输说明 (#923)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#923](https://github.com/Traitome/oxo-flow/pull/923))
- **Web：** 参考状态小问题清理——文档逐基因组真实性、暂存提示、死徽章分支 (#922)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#922](https://github.com/Traitome/oxo-flow/pull/922))
- **Web：** EnvPair 差异键携带 system 环境规范 (#920)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#920](https://github.com/Traitome/oxo-flow/pull/920))
- **Web：** 分享 URL 遵循实际传输——oxo+http 默认，OXO_FLOW_PUBLIC_URL 覆盖 (#907 R16) (#919)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#919](https://github.com/Traitome/oxo-flow/pull/919))
- **Web：** 将未绑定通配符失败分类为 unbound_wildcard (#907 P1-3) (#917)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#917](https://github.com/Traitome/oxo-flow/pull/917))
- **Web：** #907 A 批后端——版本真实性、webhook 门禁、TOML 错误、dry_run (#916)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#916](https://github.com/Traitome/oxo-flow/pull/916))
- **Web：** 在 OpenAPI 记录 POST /api/events/ticket，并修正过期认证注释 (#914)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#914](https://github.com/Traitome/oxo-flow/pull/914))
- **Web：** 修正 GET /api/events OpenAPI 参数——ticket 而非 token (#913)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#913](https://github.com/Traitome/oxo-flow/pull/913))
- **Web：** #907 B3 前端 UX——真实会话消息、实时身份、输出计数 (#912)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#912](https://github.com/Traitome/oxo-flow/pull/912))
- **Web：** 如实报告参考基因组状态 (#907 P1-4) (#910)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#910](https://github.com/Traitome/oxo-flow/pull/910))
- **Web：** 结构化请求体/查询拒绝、webhook URL+secret 门禁、登录暴力破解限制器 (#907) (#909)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#909](https://github.com/Traitome/oxo-flow/pull/909))
- **Web：** 监控失败分类、DAG 指标分区、稳定告警 ID (#907 B1) (#908)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#908](https://github.com/Traitome/oxo-flow/pull/908))
- **评估：** 知识刷新 #880 后重新同步金标准集 (#902) (#902)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#902](https://github.com/Traitome/oxo-flow/pull/902))
- **配置：** 为用户声明保留 auto-discovered 样本组名称 (#895) (#897)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#897](https://github.com/Traitome/oxo-flow/pull/897))
- **命令行：** 以 reclaim_free_disk 下限门控运行结束临时文件清理 (#896)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#896](https://github.com/Traitome/oxo-flow/pull/896))
- **核心：** include 时合并模块样本域 (#894)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#894](https://github.com/Traitome/oxo-flow/pull/894))
- **界面：** CLI、核心、Web、AI 中语法正确的计数字符串 (#892)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#892](https://github.com/Traitome/oxo-flow/pull/892))
- **命令行：** 通过容忍失败的 narrate 写入器路由主路径警告 (#890) (#891)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#891](https://github.com/Traitome/oxo-flow/pull/891))
- **命令行：** 容忍 narrate 写入时 stderr 已死 (#889)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#889](https://github.com/Traitome/oxo-flow/pull/889))

### 文档 {#documentation_15}

- **AI：** 缩小 AiPluginRegistry 范围——不再声称支持动态配置加载 (#965) (#969)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#969](https://github.com/Traitome/oxo-flow/pull/969))
- **README：** 将 Peng (mugpeng) 加入贡献者列表 (#905)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#905](https://github.com/Traitome/oxo-flow/pull/905))
- **评估：** 在审查评论中记录 tool-021 ivar 的 KB 无依据来源 (#903)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#903](https://github.com/Traitome/oxo-flow/pull/903))
- **Schema：** 用真实删除语义修正 temporary 描述 (#898)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#898](https://github.com/Traitome/oxo-flow/pull/898))

### 功能 {#features_14}

- **Web：** 将应用导航统一为单个可折叠、按角色过滤的侧边栏 (#947) (#949)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#949](https://github.com/Traitome/oxo-flow/pull/949))
- **Web：** 来源证明透传与 GET /api/runs/{id}/provenance-verify (CLI→web parity #4) (#942)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#942](https://github.com/Traitome/oxo-flow/pull/942))
- **Web：** 受保护树漂移预览端点 (issue #935 slice 3) (#941)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#941](https://github.com/Traitome/oxo-flow/pull/941))
- **Web：** POST /api/data/verify——通过 HTTP 执行 verify-data 审计 (issue #935 P2) (#940)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#940](https://github.com/Traitome/oxo-flow/pull/940))
- **Web：** POST /api/runs 上的 Allow_protected_drift 透传 (issue #935) (#939)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#939](https://github.com/Traitome/oxo-flow/pull/939))
- **命令行：** verify-data 命令——对照厂商 md5 伴随文件审计数据树 (#935 P2) (#937)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#937](https://github.com/Traitome/oxo-flow/pull/937))
- **核心：** 受保护数据树——漂移基线与运行门禁 (#935 P1) (#936)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#936](https://github.com/Traitome/oxo-flow/pull/936))
- **Web：** 在 POST /api/runs 暂存 [[include]] 源和配置覆盖 (#930)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#930](https://github.com/Traitome/oxo-flow/pull/930))
- **Web：** #907 B 批前端 UX——手风琴、删除模态框、真实 AI 状态 (#918)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#918](https://github.com/Traitome/oxo-flow/pull/918))
- **引擎：** [engine] tmp_dir 全局临时目录路由 (#907) (#911)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#911](https://github.com/Traitome/oxo-flow/pull/911))
- **环境：** 共享 pixi/venv 环境存储与垃圾回收 (#904) (#906)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#906](https://github.com/Traitome/oxo-flow/pull/906))
- **来源证明：** 在检查点记录逐 include 解析后的 git SHA (#899) (#900)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#900](https://github.com/Traitome/oxo-flow/pull/900))
- **命令行：** 按 include 模块分组运行计划/失败输出 (#887) (#888)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#888](https://github.com/Traitome/oxo-flow/pull/888))

### 其他变更 {#other-changes_4}

- --base-path 下的挂载根路由现在携带安全响应头 (#967)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#967](https://github.com/Traitome/oxo-flow/pull/967))

### 重构 {#refactoring_3}

- **Web：** 将运行列表查询组装移至服务层 (#948 P2-6) (#954)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#954](https://github.com/Traitome/oxo-flow/pull/954))
- **命令行：** 将 commands/run.rs 拆分为 run/ 模块目录 (#948 P2-5) (#953)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#953](https://github.com/Traitome/oxo-flow/pull/953))
- **AI：** 单一规范提供商凭据链 (#948 P2-3) (#951)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#951](https://github.com/Traitome/oxo-flow/pull/951))

### 测试 {#testing_3}

- **基础设施：** 继续等待存活但缓慢的服务器子进程 (#958) (#970)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#970](https://github.com/Traitome/oxo-flow/pull/970))
- **Web：** unbound_wildcard 告警路径端到端覆盖 (#917 NIT-2) (#921)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#921](https://github.com/Traitome/oxo-flow/pull/921))

## [0.24.1] — 2026-10-21 {#0241-2026-10-21}

### 错误修复 {#bug-fixes_20}

- **核心：** 文件系统发现的通配符组合采用确定性顺序 (#886)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#886](https://github.com/Traitome/oxo-flow/pull/886))
- **引擎：** 完整运行和 expand_inputs 的感知 when 闭包 (#882, #883) (#885)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#885](https://github.com/Traitome/oxo-flow/pull/885))
- **依赖：** 从 s3-storage 依赖图移除旧 AWS TLS 栈 (#876) (#878)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#878](https://github.com/Traitome/oxo-flow/pull/878))

### 文档 {#documentation_16}

- 将 S3 测试指南指向 RustFS；MinIO 社区服务器已归档 (#877)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#877](https://github.com/Traitome/oxo-flow/pull/877))

### 功能 {#features_15}

- **配置：** 注入 paired_pairs_list/paired_pairs_count (#881) (#884)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#884](https://github.com/Traitome/oxo-flow/pull/884))

### 维护 {#maintenance_11}

- **知识库：** 2026-10-16 自动知识刷新 (#880)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#880](https://github.com/Traitome/oxo-flow/pull/880))

## [0.24.0] — 2026-10-15 {#0240-2026-10-15}

### 错误修复 {#bug-fixes_21}

- **依赖：** 修补 rustls 0.23.46，并忽略旧栈 RUSTSEC-2026-0346/0349 ([@ShixiangWang](https://github.com/ShixiangWang))
- **引擎：** 运行中回收扩展扇出 output_pattern 生产者实例 (#846) (#875)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#875](https://github.com/Traitome/oxo-flow/pull/875))
- **引擎：** N 次看门狗触发后重新排队卡住规则；E 行携带分发状态 (#874)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#874](https://github.com/Traitome/oxo-flow/pull/874))
- **配置：** 重复样本所有者警告仅在真实路径冲突时触发 (#871) (#873)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#873](https://github.com/Traitome/oxo-flow/pull/873))
- **DAG：** 通过位置规范化连接通配符输入 (#863) (#870)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#870](https://github.com/Traitome/oxo-flow/pull/870))
- **命令行：** debug --rule 接受模板规则名并建议最近匹配 (#869)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#869](https://github.com/Traitome/oxo-flow/pull/869))
- **lint：** 互补 when 门禁将 W033 降为信息级 (#860) (#867)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#867](https://github.com/Traitome/oxo-flow/pull/867))
- **就绪：** 将 protected_output 副作用视为工作流产物 (#865) (#868)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#868](https://github.com/Traitome/oxo-flow/pull/868))
- **命令行：** 通过 --json-output 以 JSON 输出 dry-run 预览 (#864) (#866)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#866](https://github.com/Traitome/oxo-flow/pull/866))
- **命令行：** status 自动将工作流文件解析到同级检查点 (#859) (#861)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#861](https://github.com/Traitome/oxo-flow/pull/861))
- **引擎：** 将自动检测内存限制到 cgroup memory.max (#855) (#857)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#857](https://github.com/Traitome/oxo-flow/pull/857))

### 功能 {#features_16}

- **引擎：** 规则失败时发出 rule_failed 执行事件 (#856) (#858)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#858](https://github.com/Traitome/oxo-flow/pull/858))

## [0.23.2] — 2026-10-11 {#0232-2026-10-11}

### 错误修复 {#bug-fixes_22}

- **命令行：** 在 validate/plan 预检 pixi 清单；拆分运行修复 (#848) (#854)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#854](https://github.com/Traitome/oxo-flow/pull/854))
- **引擎：** 获取资源后标记 started_at；增加 enqueued_at (#850) (#852)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#852](https://github.com/Traitome/oxo-flow/pull/852))
- **引擎：** spawn 看门狗不再对资源排队规则报错 (#847)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#851](https://github.com/Traitome/oxo-flow/pull/851))

### 文档 {#documentation_17}

- **术语表：** 增加目录中缺失的诊断代码 (#842)  ([@mugpeng](https://github.com/mugpeng)) ([#842](https://github.com/Traitome/oxo-flow/pull/842))
- 在 README 列出 plan/check 别名，刷新测试计数 (#841)  ([@mugpeng](https://github.com/mugpeng)) ([#841](https://github.com/Traitome/oxo-flow/pull/841))

### 功能 {#features_17}

- **命令行：** status 显示检查点快照新鲜度 (#849) (#853)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#853](https://github.com/Traitome/oxo-flow/pull/853))
- **引擎：** 运行时磁盘压力监控与运行中回收 (#843) (#845)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#845](https://github.com/Traitome/oxo-flow/pull/845))

## [0.23.1] — 2026-10-08 {#0231-2026-10-08}

### 错误修复 {#bug-fixes_23}

- **预检：** SCI-AGG-RACE 逐维输出键控 (#829) (#834)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#834](https://github.com/Traitome/oxo-flow/pull/834))
- **指纹：** 将文件环境内容纳入规则指纹 (#827)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#827](https://github.com/Traitome/oxo-flow/pull/827))
- **引擎：** 每次解析仅发一次重复所有者警告 (#825)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#825](https://github.com/Traitome/oxo-flow/pull/825))
- **配置：** 跨来源的重复配对与组 ID 去重；冲突则报错 (#824)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#824](https://github.com/Traitome/oxo-flow/pull/824))
- **VS Code：** openExternal 原样保留报告问题 URL (#822)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#822](https://github.com/Traitome/oxo-flow/pull/822))

### 持续集成/持续交付 {#cicd_3}

- 跳过子树未变化的验证作业（仅 PR/push） (#821)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#821](https://github.com/Traitome/oxo-flow/pull/821))

### 文档 {#documentation_18}

- **运行：** 记录 #826 后端预检中止和 #825 重复所有权警告 (#840)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#840](https://github.com/Traitome/oxo-flow/pull/840))
- 记录指纹中的环境文件内容和 pixi 缓存键 (#828)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#828](https://github.com/Traitome/oxo-flow/pull/828))
- 从亮点中移除标题和框架标题 ([@ShixiangWang](https://github.com/ShixiangWang))
- 增加 CNS 投稿信亮点 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_18}

- **工作目录：** 自动将工具惯例索引伴随文件链接到工作目录 (#837) (#839)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#839](https://github.com/Traitome/oxo-flow/pull/839))
- **运行：** 将工作流仓库源以符号链接到工作目录 (#837) (#838)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#838](https://github.com/Traitome/oxo-flow/pull/838))
- **运行：** 成功规则声明的日志为空时给出信息提示 (#832) (#836)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#836](https://github.com/Traitome/oxo-flow/pull/836))
- **命令行：** `plan` 作为 dry-run 的子命令别名（#831）（#835） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#835](https://github.com/Traitome/oxo-flow/pull/835))
- **lint：** W034 用于永不替换的输入/输出占位符 (#830) (#833)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#833](https://github.com/Traitome/oxo-flow/pull/833))
- **运行：** 执行任何内容前预检环境后端可用性 (#826)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#826](https://github.com/Traitome/oxo-flow/pull/826))

## [0.23.0] — 2026-10-03 {#0230-2026-10-03}

### 错误修复 {#bug-fixes_24}

- **VS Code：** 审计批处理——发布可靠性、首次运行 UX、报告问题 (#817)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#817](https://github.com/Traitome/oxo-flow/pull/817))

### 持续集成/持续交付 {#cicd_4}

- 减少浪费算力——rust-cache、docker 分层与缓存、构建去重 (#818)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#818](https://github.com/Traitome/oxo-flow/pull/818))

### 文档 {#documentation_19}

- 将 VSCE_PAT 标记为已供应，并对齐 PAT 配置说明 (#816)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#816](https://github.com/Traitome/oxo-flow/pull/816))
- **技能：** 在入口表指向 VS Code 扩展 (#815)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#815](https://github.com/Traitome/oxo-flow/pull/815))

### 功能 {#features_19}

- **VS Code：** AI 生成可使用编辑器语言模型 (#820)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#820](https://github.com/Traitome/oxo-flow/pull/820))
- **VS Code：** 图格式快速选择与运行后自动打开图 (#809) (#814)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#814](https://github.com/Traitome/oxo-flow/pull/814))
- **VS Code：** 保存时格式化设置 (#808) (#813)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#813](https://github.com/Traitome/oxo-flow/pull/813))
- **VS Code：** 在 [[rules]] 标题上运行 CodeLens (#807) (#812)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#812](https://github.com/Traitome/oxo-flow/pull/812))
- **VS Code：** #806——首次 .oxoflow 设置入门指南 (#811)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#811](https://github.com/Traitome/oxo-flow/pull/811))

## [0.22.0] — 2026-10-03 {#0220-2026-10-03}

### 错误修复 {#bug-fixes_25}

- **持续集成：** sync-version 期间提交 VS Code 扩展清单 (#810)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#810](https://github.com/Traitome/oxo-flow/pull/810))
- **评估：** 金标准集可审查——裁判保真度、一致性 lint、已验证修复 (#802)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#802](https://github.com/Traitome/oxo-flow/pull/802))

### 功能 {#features_20}

- **VS Code：** 显示运行状态与清理输出命令、编辑器标题按钮 (#805)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#805](https://github.com/Traitome/oxo-flow/pull/805))
- **VS Code：** 任务类型字段、基于任务的 AI 生成、资源作用域可执行路径 (#804)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#804](https://github.com/Traitome/oxo-flow/pull/804))
- **VS Code：** VS Code 扩展与发布时 VSIX 发布 (#803)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#803](https://github.com/Traitome/oxo-flow/pull/803))

## [0.21.2] — 2026-10-02 {#0212-2026-10-02}

### 错误修复 {#bug-fixes_26}

- **DAG：** 生产者 when 门禁为 false 时保留 optional="any" 规则 (#801)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#801](https://github.com/Traitome/oxo-flow/pull/801))
- **AI：** 解析 --ai-recover 响应中提示要求的标题 (#799)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#799](https://github.com/Traitome/oxo-flow/pull/799))
- **环境：** Mamba 后端与 conda 包装对等——PATH 重导出与回退参数 (#798)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#798](https://github.com/Traitome/oxo-flow/pull/798))
- **捆绑包：** 在已发布捆绑包中包含子工作流文件 (#797)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#797](https://github.com/Traitome/oxo-flow/pull/797))
- **命令行：** 将连字符配置覆盖规范到已声明键 (#794) (#795)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#795](https://github.com/Traitome/oxo-flow/pull/795))
- **验证：** E018——拒绝 when 条件中无法识别的裸标识符 (issue #791) (#792)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#792](https://github.com/Traitome/oxo-flow/pull/792))
- **Web：** is_configured 现在反映环境发现的 AI 提供商 (#789)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#789](https://github.com/Traitome/oxo-flow/pull/789))
- **Web：** /api/auth/me 不识别 X-API-Key 凭据 (#788)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#788](https://github.com/Traitome/oxo-flow/pull/788))
- **核心：** diff_workflows 漏掉 script 字段变化 (#787)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#787](https://github.com/Traitome/oxo-flow/pull/787))
- **Web：** /api/metrics uptime_secs 报告主机启动时间而非进程运行时间 (#786)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#786](https://github.com/Traitome/oxo-flow/pull/786))
- **运行：** 缺少外部源输入时快速失败——绝不因陈旧信用退出 0 (#782)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#782](https://github.com/Traitome/oxo-flow/pull/782))
- **模板：** 复制画廊模板 04-15 引用的 conda 环境文件 (#781)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#781](https://github.com/Traitome/oxo-flow/pull/781))
- **预检：** SCI-AGG-RACE 漏掉输出使用 {config.*} 路径的竞争 (#779)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#779](https://github.com/Traitome/oxo-flow/pull/779))
- **文档：** DAG 边推断是尽力而为的宽匹配，而非仅精确字符串 (#776)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#776](https://github.com/Traitome/oxo-flow/pull/776))
- **报告：** 在扫描说明中呈现 ScanStats::unreadable (#774) (#775)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#775](https://github.com/Traitome/oxo-flow/pull/775))

### 文档 {#documentation_20}

- **发布：** 在捆绑包内容清单列出包含的子工作流文件 (#800)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#800](https://github.com/Traitome/oxo-flow/pull/800))
- **参考：** 澄清命名 I/O 占位符与 --samples 隐式组 ([@ShixiangWang](https://github.com/ShixiangWang))
- 记录连字符/下划线覆盖键规范化 (issue #794) (#796)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#796](https://github.com/Traitome/oxo-flow/pull/796))
- **参考：** 记录 E018——when 条件拒绝无法识别的裸标识符 (#793)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#793](https://github.com/Traitome/oxo-flow/pull/793))
- **AI：** 澄清 translate 草稿 ID 与已保存 pipeline_id 语义 (#790)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#790](https://github.com/Traitome/oxo-flow/pull/790))
- **画廊 03：** 显示真实 validate 输出及预期缺失输入警告 (#785)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#785](https://github.com/Traitome/oxo-flow/pull/785))
- **画廊 16：** 所有样本低于稀释深度的失败与补救 (#784)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#784](https://github.com/Traitome/oxo-flow/pull/784))
- **运行：** 记录缺失源输入快速失败门禁 (#783)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#783](https://github.com/Traitome/oxo-flow/pull/783))
- 修正三个对照实时运行验证的过期输出样例 (#777)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#777](https://github.com/Traitome/oxo-flow/pull/777))

### 维护 {#maintenance_12}

- **知识库：** 2026-10-01 自动知识刷新 (#780)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#780](https://github.com/Traitome/oxo-flow/pull/780))

## [0.21.1] — 2026-10-01 {#0211-2026-10-01}

### 错误修复 {#bug-fixes_27}

- **Web：** 被中止杀死的兄弟规则显示为已跳过，而非永久待处理 (issue #767) (#769)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#769](https://github.com/Traitome/oxo-flow/pull/769))
- **Web：** 在 stderr_tail 旁呈现 rule_runs stdout_tail (issue #765) (#766)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#766](https://github.com/Traitome/oxo-flow/pull/766))
- **Web：** 运行报告感知失败 (issue #759) (#764)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#764](https://github.com/Traitome/oxo-flow/pull/764))
- **Web：** 呈现检查点 rule_runs 退出码与 stderr 尾部 (issue #758) (#763)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#763](https://github.com/Traitome/oxo-flow/pull/763))
- **核心、Web：** 解析时拒绝保留 [[values]] 名称；重试计划如实反映执行前失败 (issue #760) (#762)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#762](https://github.com/Traitome/oxo-flow/pull/762))
- **核心、命令行：** 容忍 expand_inputs 烘焙的缺失输入；清理失败规则的过期输出 (issues #757, #756) (#761)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#761](https://github.com/Traitome/oxo-flow/pull/761))
- **预检：** 删除 SCI-MUTECT2-TUMOR-ONLY 中无法验证的“远差”引用 (#755)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#755](https://github.com/Traitome/oxo-flow/pull/755))
- **捆绑包：** 样本/配对发现回退到 --workdir (#751) (#754)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#754](https://github.com/Traitome/oxo-flow/pull/754))
- **执行器：** 检查点保存使用唯一暂存文件名 (#750)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#750](https://github.com/Traitome/oxo-flow/pull/750))
- **执行器：** 终止跳过时清除 spawn 时运行标记 (issue #747) (#748)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#748](https://github.com/Traitome/oxo-flow/pull/748))
- **Web：** 限制剩余整日志读取；status 优先持久化运行集合 (issue #734) (#746)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#746](https://github.com/Traitome/oxo-flow/pull/746))
- **核心、命令行：** 统一内存语法与显式 PBS/SGE 单位；RSS 与 split.n 对齐 (issue #740) (#745)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#745](https://github.com/Traitome/oxo-flow/pull/745))
- **核心：** 本地执行器和所有集群后端共享墙钟时间解析器 (issue #737) (#744)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#744](https://github.com/Traitome/oxo-flow/pull/744))
- 第二轮 when 感知覆盖 deep_check、config_impact、lint 和 Web (issue #739) (#743)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#743](https://github.com/Traitome/oxo-flow/pull/743))
- **Web：** 配额收集器通过 effective_memory 计算 [rules.resources].memory (issue #738) (#741)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#741](https://github.com/Traitome/oxo-flow/pull/741))
- **Web：** 后台轮询器和启动恢复优先使用 stat 门禁 (issue #735) (#736)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#736](https://github.com/Traitome/oxo-flow/pull/736))
- **核心：** 深度检查通过引擎评估器跳过 when 关闭规则 (issue #717) (#731)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#731](https://github.com/Traitome/oxo-flow/pull/731))
- **Web：** ZIP 下载跳过非普通文件；mkfifo 回归测试 (#714 addendum) (#729)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#729](https://github.com/Traitome/oxo-flow/pull/729))
- **Web：** 诊断和报告端点读取有界 execution.log 尾部 (issue #710) (#727)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#727](https://github.com/Traitome/oxo-flow/pull/727))
- **核心：** LSF 墙钟时间无法解析时原样渲染；内存共享引擎解析器 (issues #715, #716) (#726)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#726](https://github.com/Traitome/oxo-flow/pull/726))
- **Web：** 加固诊断模式匹配，与 AI 监控共享表 (issues #708, #709) (#725)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#725](https://github.com/Traitome/oxo-flow/pull/725))
- **安全：** 残余读取点优先使用 stat 普通文件门禁 (#714) (#724)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#724](https://github.com/Traitome/oxo-flow/pull/724))
- **核心：** result.rs 中优先使用 stat 的 is_regular_file 门禁 (issue #713) (#723)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#723](https://github.com/Traitome/oxo-flow/pull/723))
- **Web：** 使用配置展开后的规则构建 Web DAG (issue #707) (#721)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#721](https://github.com/Traitome/oxo-flow/pull/721))
- **命令行：** 恢复横幅协调 when 关闭规则 (issue #690) (#711)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#711](https://github.com/Traitome/oxo-flow/pull/711))
- **核心：** when 原子文件读取优先使用 stat 门禁——FIFO 会挂起调度循环 (#706)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#706](https://github.com/Traitome/oxo-flow/pull/706))
- **检查点：** #690——when 关闭规则不再显示为失败 (#699)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#699](https://github.com/Traitome/oxo-flow/pull/699))
- **就绪：** 跳过 when-false 规则——其输入是幽灵缺失文件 (#698)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#698](https://github.com/Traitome/oxo-flow/pull/698))
- **Web：** 通过引擎解析器以真实 MB 报告运行内存估计 (#697)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#697](https://github.com/Traitome/oxo-flow/pull/697))
- **检查点：** 绝不为校验和打开特殊文件——FIFO 会在启动时挂起 (#695) (#696)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#696](https://github.com/Traitome/oxo-flow/pull/696))
- **环境：** 在求解器冲突前分类 conda 链接阶段失败 (#694)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#694](https://github.com/Traitome/oxo-flow/pull/694))
- **核心：** 在 rule_runs 持久化有界 stdout_tail——报告/AI 也能看到 stdout (#692)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#692](https://github.com/Traitome/oxo-flow/pull/692))

### 文档 {#documentation_21}

- **Web API：** 对齐 status/report/retry 条目与已合并行为 (#762/#766/#767/#769) (#770)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#770](https://github.com/Traitome/oxo-flow/pull/770))
- **状态：** 对齐 when 关闭输出样例与 CLI；修复 run.md 锚点 (#753)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#753](https://github.com/Traitome/oxo-flow/pull/753))
- **发布：** 修正捆绑包数据路径语义与解析时发现提示 (#752)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#752](https://github.com/Traitome/oxo-flow/pull/752))
- **参考：** 将参考页与已验证引擎行为对齐 (#722)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#722](https://github.com/Traitome/oxo-flow/pull/722))
- **教程：** 修复对照 v0.21.0 验证的两个入门漂移点 (#718)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#718](https://github.com/Traitome/oxo-flow/pull/718))
- **命令：** 对照 CLI 实现审计修复 18 个参考页 (#712)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#712](https://github.com/Traitome/oxo-flow/pull/712))
- **命令行：** 修复 config_comments 中过期的 join() 文档注释 ([@ShixiangWang](https://github.com/ShixiangWang))
- 站点内容审计轮次——对照引擎源码和实时运行验证声明 (#704)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#704](https://github.com/Traitome/oxo-flow/pull/704))
- **指南：** AI 会话目录解析与模块缓存 @<hash> 命名 ([@ShixiangWang](https://github.com/ShixiangWang))
- **指南：** Report.md 自动发现文件名遵循格式；MultiQC 说明 (#703)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#703](https://github.com/Traitome/oxo-flow/pull/703))
- **指南：** 修正 graph.md 中 metro 分区顺序声明 (#702)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#702](https://github.com/Traitome/oxo-flow/pull/702))
- **指南：** 对齐集群调度器字符串与 LSF 内存示例 (#701)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#701](https://github.com/Traitome/oxo-flow/pull/701))
- **指南：** when 关闭规则是跳过而非失败——所有页面对齐 #690 修复 (#700)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#700](https://github.com/Traitome/oxo-flow/pull/700))

### 功能 {#features_21}

- **核心：** 可配置 stdout/stderr 尾部大小，默认 64 KiB (#720)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#720](https://github.com/Traitome/oxo-flow/pull/720))

### 维护 {#maintenance_13}

- **依赖：** 将 utoipa 从 5.5.0 升级到 6.0.0 (#773)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#773](https://github.com/Traitome/oxo-flow/pull/773))
- **依赖：** 升级 cargo-minor-patch 组，共 3 项 (#772)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#772](https://github.com/Traitome/oxo-flow/pull/772))
- **依赖：** 在 /frontend 升级 npm-minor-patch 组，共 5 项 (#771)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#771](https://github.com/Traitome/oxo-flow/pull/771))
- **前端：** 将 brace-expansion 升级以修复 3 个 HIGH DoS 建议 (issue #732) (#733)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#733](https://github.com/Traitome/oxo-flow/pull/733))

## [0.21.0] — 2026-09-28 {#0210-2026-09-28}

### 错误修复 {#bug-fixes_28}

- **核心：** 识别任意位置的 GNU 置换 rm 标志 (#689)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#689](https://github.com/Traitome/oxo-flow/pull/689))
- **核心：** spawn 看门狗、权威运行集合持久化、有界设置锁等待 (#685) (#686)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#686](https://github.com/Traitome/oxo-flow/pull/686))
- **核心：** 加固 shell 安全验证器（短路、置换 rm、符号链接逃逸） (#674)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#674](https://github.com/Traitome/oxo-flow/pull/674))
- **命令行：** 脚本可读取退出码；孤立清理/touch 传播失败；捆绑入口受控 (#681)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#681](https://github.com/Traitome/oxo-flow/pull/681))
- **Web：** SQL 搜索可见性、webhook 秘密封装、会话清理；CI 增加评估测试 (#684)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#684](https://github.com/Traitome/oxo-flow/pull/684))
- **前端：** 修复 SSE 孤立泄漏、转义引导 TOML、呈现结构化错误、客户端健壮性 (#680)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#680](https://github.com/Traitome/oxo-flow/pull/680))
- **核心：** 快照跳过镜像到 missing_input_patterns；模式感知远程可选暂存；日志写入失败 (#679)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#679](https://github.com/Traitome/oxo-flow/pull/679))
- **AI：** 重定向筛查 MCP 客户端、凭据优先级、空截断守卫、UTF-8 安全流、注册表自写 (#678)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#678](https://github.com/Traitome/oxo-flow/pull/678))
- **Web：** 远程运行遵守取消并容忍瞬时轮询错误 (#677)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#677](https://github.com/Traitome/oxo-flow/pull/677))
- **Web：** 六项审计修复——分享过期界限、恢复守卫、分页契约、OAuth token 泄露、ZIP 处置 (#676)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#676](https://github.com/Traitome/oxo-flow/pull/676))
- **执行器：** rm 验证器在子 Shell 闭合括号停止 (#675)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#675](https://github.com/Traitome/oxo-flow/pull/675))
- **核心：** 清单快照和检测遵守可选输入 (#633) (#638)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#638](https://github.com/Traitome/oxo-flow/pull/638))
- **Web：** 探测并暴露运行执行所用引擎 CLI 版本 (#579) (#636)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#636](https://github.com/Traitome/oxo-flow/pull/636))
- 将工作流文件 [ai] 区段加入允许列表 (#634) (#635)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#635](https://github.com/Traitome/oxo-flow/pull/635))
- **持续集成：** MD032 lint 配置必须是真正的纯 .jsonc 文件 (#631)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#631](https://github.com/Traitome/oxo-flow/pull/631))
- **Web：** 浏览器审计 UI 润色批处理 (#578) (#630)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#630](https://github.com/Traitome/oxo-flow/pull/630))
- **报告：** 内建模板渲染所有 ReportContent 变体 (#629)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#629](https://github.com/Traitome/oxo-flow/pull/629))
- **Web：** 终止 SSE 事件时重新获取运行详情窗格 (#577) (#628)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#628](https://github.com/Traitome/oxo-flow/pull/628))
- **核心：** S3 后端——分段上传、超时、类型化 404 (#575) (#627)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#627](https://github.com/Traitome/oxo-flow/pull/627))
- **Web：** 独立二进制接受主机名绑定 (#573) (#625)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#625](https://github.com/Traitome/oxo-flow/pull/625))
- **Webhook：** 从请求错误移除凭据 URL；禁止重定向重放 (#574) (#626)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#626](https://github.com/Traitome/oxo-flow/pull/626))
- **Web：** 关闭时结束 SSE 流以完成优雅排空 (#572) (#624)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#624](https://github.com/Traitome/oxo-flow/pull/624))
- **部署：** Docker CMD/健康检查遵守 compose 环境；修复 PostgreSQL 注释 (#570) (#622)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#622](https://github.com/Traitome/oxo-flow/pull/622))
- **Web：** 独立二进制共享 serve/desktop 启动步骤 (#569) (#621)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#621](https://github.com/Traitome/oxo-flow/pull/621))
- **引擎、部署：** W033 空 scatter 语义（#616）；compose 环境透传（#568）（#620） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#620](https://github.com/Traitome/oxo-flow/pull/620))
- W033 空 scatter 语义（#616）、质量门禁（#557）、锁卫生（#556）、端到端修复（#619） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#619](https://github.com/Traitome/oxo-flow/pull/619))
- **前端：** 修复非安全上下文 UUID 回退无限递归 (#608 follow-up) (#612)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#612](https://github.com/Traitome/oxo-flow/pull/612))
- **检查点：** 空配置可选输入不得清点整个工作目录 (#611)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#611](https://github.com/Traitome/oxo-flow/pull/611))
- **持续集成：** :latest 提升在最新发布查询失败时硬失败 (#552) (#610)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#610](https://github.com/Traitome/oxo-flow/pull/610))
- **前端：** 聊天重新生成；非安全上下文 UUID；符合规范的 SSE 解析器 (#550) (#608)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#608](https://github.com/Traitome/oxo-flow/pull/608))
- **前端：** 401 重定向登录；破坏性操作失败可见 (#549) (#607)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#607](https://github.com/Traitome/oxo-flow/pull/607))
- **前端：** DAG 自动布局从实际边派生 parentIds (#548) (#606)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#606](https://github.com/Traitome/oxo-flow/pull/606))
- **前端：** 修复三个 SPA 状态竞争 (#547) (#605)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#605](https://github.com/Traitome/oxo-flow/pull/605))
- **前端：** 启用 TypeScript 严格模式 (#546) (#604)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#604](https://github.com/Traitome/oxo-flow/pull/604))
- **Web：** GET /api/ai/config/user 返回含高级字段的存储行 (#545) (#603)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#603](https://github.com/Traitome/oxo-flow/pull/603))
- **AI：** parse_verdict 失效安全；私有有界会话归档；完整 URL 依据 (#544) (#602)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#602](https://github.com/Traitome/oxo-flow/pull/602))
- **AI：** 长度截断的完成内容进入重试循环，绝不交付 (#543) (#601)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#601](https://github.com/Traitome/oxo-flow/pull/601))
- **AI：** 将空轮次提醒并入 Tool 消息 (#542) (#600)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#600](https://github.com/Traitome/oxo-flow/pull/600))
- **命令行：** 六项契约修复——UTF-8 切片、标志优先级、本地源保护、工作目录输出、AI JSON、无 ANSI stderr (#541) (#599)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#599](https://github.com/Traitome/oxo-flow/pull/599))
- **命令行：** batch/clean 退出码反映失败；SIGINT 发出 JSON 摘要和 webhook (#540) (#598)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#598](https://github.com/Traitome/oxo-flow/pull/598))
- **命令行：** AI 叙述到 stderr；--json 下抑制 (#539) (#597)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#597](https://github.com/Traitome/oxo-flow/pull/597))
- **命令行：** resume 遵守显式检查点路径参数 (#538) (#596)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#596](https://github.com/Traitome/oxo-flow/pull/596))
- **展开：** 转义烘焙 when 谓词中的包装引号 (#537) (#595)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#595](https://github.com/Traitome/oxo-flow/pull/595))
- **集群：** 用 serde_json 序列化驱动事件和状态文件 (#536) (#594)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#594](https://github.com/Traitome/oxo-flow/pull/594))
- **容器：** 以运行时环境名预构建内联 conda 规范 (#535) (#593)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#593](https://github.com/Traitome/oxo-flow/pull/593))
- **安全：** 引用生成 shell 中客户端控制的路径；弥合后端边界缺口 (#534) (#592)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#592](https://github.com/Traitome/oxo-flow/pull/592))
- **检查点：** config_impact 覆盖 output_pattern/expand_inputs；仅逐组注入键 (#533) (#591)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#591](https://github.com/Traitome/oxo-flow/pull/591))
- **环境：** 将规范内容哈希纳入文件环境缓存键 (#532) (#590)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#590](https://github.com/Traitome/oxo-flow/pull/590))
- **展开：** 仅 when 的配对/组作用域仍逐组合扇出 (#531) (#589)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#589](https://github.com/Traitome/oxo-flow/pull/589))
- **诊断：** 共享配对/组通配符词汇；完整新通配符注册表 (#530) (#588)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#588](https://github.com/Traitome/oxo-flow/pull/588))
- **诊断：** 将检测器扫描字段扩大到运行时展开面 (#529) (#587)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#587](https://github.com/Traitome/oxo-flow/pull/587))
- **检查点：** output_pattern_domains 规范序列化 (#528) (#586)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#586](https://github.com/Traitome/oxo-flow/pull/586))
- **执行器：** 将批量同步 I/O 移出 tokio 工作线程 (#527) (#585)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#585](https://github.com/Traitome/oxo-flow/pull/585))
- **执行器：** 重试尝试以尝试边界标记累积输出 (#526) (#584)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#584](https://github.com/Traitome/oxo-flow/pull/584))
- **执行器：** 中止降级以 kill 快照成员为条件；SIGINT 清理记录信号证据 (#525) (#583)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#583](https://github.com/Traitome/oxo-flow/pull/583))
- **执行器：** 中止时杀死辅助子进程；阻塞池杀死扫描与中止后快照 (#524) (#582)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#582](https://github.com/Traitome/oxo-flow/pull/582))
- **安全：** 运行路径执行规则字段验证；内存解析防溢出 (#523) (#581)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#581](https://github.com/Traitome/oxo-flow/pull/581))
- **安全：** 一次性 SSE 票据取代事件流 URL 中的 ?token= (#522) (#567)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#567](https://github.com/Traitome/oxo-flow/pull/567))
- **安全：** 将 data/analyze、perceive、validate base_dir 限制到用户工作区 (#521) (#566)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#566](https://github.com/Traitome/oxo-flow/pull/566))
- **安全：** 增加登出；删除用户时级联会话/API 密钥 (#520) (#565)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#565](https://github.com/Traitome/oxo-flow/pull/565))
- **安全：** 关闭六项路由级授权/配额缺口 (#519) (#564)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#564](https://github.com/Traitome/oxo-flow/pull/564))
- **安全：** AI read_file 限定工作区；MCP 端点 SSRF 筛查；readOnlyHint 建议 (#518) (#562)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#562](https://github.com/Traitome/oxo-flow/pull/562))
- **安全：** 绝不返回集群 ssh_key；静态封装；探测限管理员 (#517) (#561)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#561](https://github.com/Traitome/oxo-flow/pull/561))
- **安全：** 会话身份固定到规范 users.id；角色解析失败关闭 (#516) (#560)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#560](https://github.com/Traitome/oxo-flow/pull/560))
- **安全：** 对 /api/ai/explain、/interpret、/optimize 执行所有权检查 (#515) (#559)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#559](https://github.com/Traitome/oxo-flow/pull/559))
- **安全：** 解析单独引用的 rm 操作数，而非一概拒绝 (#514)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#514](https://github.com/Traitome/oxo-flow/pull/514))
- **中止：** 区分中止杀死的兄弟规则与自身原因失败 (issue #498) (#513)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#513](https://github.com/Traitome/oxo-flow/pull/513))
- **预检：** 占位符扫描前去除 shell 注释；抑制目录输出聚合警告 (#512)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#512](https://github.com/Traitome/oxo-flow/pull/512))
- **报告：** --plan 工作流发现错误不再循环 (#505)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#505](https://github.com/Traitome/oxo-flow/pull/505))
- **服务：** 解析期拒绝未知 --mode 值 (#504)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#504](https://github.com/Traitome/oxo-flow/pull/504))
- **集群：** squeue 请求长状态 (%T) 并接受紧凑形式 (#500)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#500](https://github.com/Traitome/oxo-flow/pull/500))
- **验证：** when 关闭规则跳过缺失输入检查 (issue #493) (#497)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#497](https://github.com/Traitome/oxo-flow/pull/497))
- **执行器：** stderr 指明致命信号；中止杀死兄弟规则如实记录为已取消 (#496)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#496](https://github.com/Traitome/oxo-flow/pull/496))
- **AI：** 将 OLLAMA_HOST 作为 ollama 端点，而非仅检测信号 (#495)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#495](https://github.com/Traitome/oxo-flow/pull/495))
- **AI：** 无法识别 OXO_FLOW_AI_PROVIDER 时警告，不再静默回退 (#494)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#494](https://github.com/Traitome/oxo-flow/pull/494))
- **环境：** 不绑定挂载 shell 残留根 token（'//'） (#492)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#492](https://github.com/Traitome/oxo-flow/pull/492))
- **运行日志：** 捕获失效/采纳诊断 (issue #484) (#490)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#490](https://github.com/Traitome/oxo-flow/pull/490))
- **检查点：** 输出最新跳过时不覆盖真实基准 (issue #484) (#483)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#483](https://github.com/Traitome/oxo-flow/pull/483))
- **结果：** scan_run_outputs 解析 {config.*} (issue #467 family) (#486)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#486](https://github.com/Traitome/oxo-flow/pull/486))
- **确定性：** 排序剩余用户可见非确定性输出 (issue #471) (#480)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#480](https://github.com/Traitome/oxo-flow/pull/480))
- **验证：** W020/E010 缺失输入检查解析 {config.*} (issue #467) (#478)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#478](https://github.com/Traitome/oxo-flow/pull/478))
- **模块：** --module 闭包和 include 契约验证解析 {config.*} (issue #468) (#479)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#479](https://github.com/Traitome/oxo-flow/pull/479))
- **验证：** 使用解析配置值构建 validate/lint DAG (issue #466) (#477)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#477](https://github.com/Traitome/oxo-flow/pull/477))
- **DAG：** 感知存在的 -t 闭包——when-false 生产者时预构建输入仍保留 (#476)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#476](https://github.com/Traitome/oxo-flow/pull/476))
- **protected_output：** 两条执行路径遵守 shell glob 模式 (issue #473) (#475)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#475](https://github.com/Traitome/oxo-flow/pull/475))
- **诊断：** v0.20.1..HEAD 独立审计——与引擎一致的 SCI-AGG-RACE、配置路由 W033、确定性来源产物（#472） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#472](https://github.com/Traitome/oxo-flow/pull/472))
- **AI：** 零配置自动检测、空密钥守卫、统一 Claude 密钥链 (#465)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#465](https://github.com/Traitome/oxo-flow/pull/465))
- **预检：** #443——样本扇出聚合规则的计划期警告 (#464)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#464](https://github.com/Traitome/oxo-flow/pull/464))
- **画廊：** 12 队列——SILENT 严格度与 GATK 链 BAM 索引 (#449)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#449](https://github.com/Traitome/oxo-flow/pull/449))
- **画廊：** plain-bwa 读组制表符处理与 mosdepth BAM 索引 (#448)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#448](https://github.com/Traitome/oxo-flow/pull/448))
- **信息：** 顶层提取前解析输入/输出目录中的 {config.*} (#460)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#460](https://github.com/Traitome/oxo-flow/pull/460))
- **格式：** 确定键顺序；阻止 config_meta 泄漏到格式化 TOML (#459)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#459](https://github.com/Traitome/oxo-flow/pull/459))
- **画廊：** 真实路径 rmarkdown 渲染与画廊 09 TOML 转义陷阱 (#450)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#450](https://github.com/Traitome/oxo-flow/pull/450))

### 持续集成/持续交付 {#cicd_5}

- 增加 cargo-deny 和 gitleaks 质量门禁；修复宏基准可靠性指标 (#618)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#618](https://github.com/Traitome/oxo-flow/pull/618))
- 关闭四个门禁缺口——校验和 pipefail+断言、部署冒烟、Playwright CI、SPA 新鲜度 (#555) (#615)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#615](https://github.com/Traitome/oxo-flow/pull/615))

### 文档 {#documentation_22}

- 修复四项审计漂移——提供商自动检测默认、desktop crate、环境表、子命令计数 (#682)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#682](https://github.com/Traitome/oxo-flow/pull/682))
- **AI：** 删除 #620 文档链接编辑留下的重复句子片段 (#632)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#632](https://github.com/Traitome/oxo-flow/pull/632))
- **部署：** 修正 TRUSTED_PROXY 和弱设置声明；增加代理限制器指南 (#571) (#623)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#623](https://github.com/Traitome/oxo-flow/pull/623))
- 准确性批处理——OAuth 环境名、serve.md 表格、MD032、README/AGENTS/知识库数字 (#551) (#609)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#609](https://github.com/Traitome/oxo-flow/pull/609))
- **Web：** 修复 pause from_rule 声明；记录 undo/redo JSON 请求体 (#511)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#511](https://github.com/Traitome/oxo-flow/pull/511))
- **教程：** env list/check 流说明与二进制大小修正 (#510)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#510](https://github.com/Traitome/oxo-flow/pull/510))
- **操作：** 修正 conda 包装形式与 init 脚手架文件列表 (#508)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#508](https://github.com/Traitome/oxo-flow/pull/508))
- **指南：** 参考审计修正（批处理退出码、lint --quiet、dry-run 警告、术语、Web API 凭据、31 子命令） (#506)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#506](https://github.com/Traitome/oxo-flow/pull/506))
- **集群：** 无 sacct 站点上集群日志不回退到 scontrol (#502)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#502](https://github.com/Traitome/oxo-flow/pull/502))
- **集群：** SLURM/PBS/SGE 示例脚本固定工作目录 (#501)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#501](https://github.com/Traitome/oxo-flow/pull/501))
- **画廊：** 04/10 演示数据供应与实时运行结果 (#499)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#499](https://github.com/Traitome/oxo-flow/pull/499))
- **DAG 引擎：** 删除已移除的 detect_output_collisions——指向 lint W033 (#491)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#491](https://github.com/Traitome/oxo-flow/pull/491))
- 最终审计小问题——gpus 措辞、文件内知识计数、画廊 07 索引伴随文件 (#488)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#488](https://github.com/Traitome/oxo-flow/pull/488))
- **故障排查：** 修复条件工作流链接深度——mkdocs --strict 失败 (#487)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#487](https://github.com/Traitome/oxo-flow/pull/487))
- **格式：** 如实标注已解析但未执行字段 (issue #469) (#481)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#481](https://github.com/Traitome/oxo-flow/pull/481))
- 在 AGENTS.md 增加工程不变量 (#474)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#474](https://github.com/Traitome/oxo-flow/pull/474))
- **temp_output：** Rustdoc 说明仅失败契约 (#456) (#463)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#463](https://github.com/Traitome/oxo-flow/pull/463))
- **画廊 16：** 实测注意事项——sklearn 分类器门禁、元数据格式、DADA2 IUPAC 陷阱 (#452)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#452](https://github.com/Traitome/oxo-flow/pull/452))
- **画廊 07：** 实测 VQSR 零方差失败模式 (#453)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#453](https://github.com/Traitome/oxo-flow/pull/453))
- **命令：** status/validate/lint/run/touch 实时验证修正 (#461)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#461](https://github.com/Traitome/oxo-flow/pull/461))
- **画廊：** 输入供应运行区段与多组学链特异性说明 (#451)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#451](https://github.com/Traitome/oxo-flow/pull/451))
- **资源预算：** 说明仅集群路径执行与 max_jobs 缺口 (#454)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#454](https://github.com/Traitome/oxo-flow/pull/454))
- **参考：** 刷新 bioconda 知识计数；记录 EnvironmentSpec gpus 语义 (#447)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#447](https://github.com/Traitome/oxo-flow/pull/447))
- **格式：** 将 pipe/input_function/checksum/format_hint 标记为已解析未实现 (#446)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#446](https://github.com/Traitome/oxo-flow/pull/446))
- **变异检测：** 增加参考准备区段 (.dict)；声明 GATK .tbi 输出 (#445)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#445](https://github.com/Traitome/oxo-flow/pull/445))
- **第一个工作流：** 修复逐样本聚合竞争——multiqc 仅以一个样本为键 (#444)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#444](https://github.com/Traitome/oxo-flow/pull/444))

### 功能 {#features_22}

- **#469：** 处理每个已记录未执行字段——实现、移除或设计定稿 (#507)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#507](https://github.com/Traitome/oxo-flow/pull/507))
- **验证：** oxo-flow validate 执行原始文件 schema 检查 (S001–S006) (#482)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#482](https://github.com/Traitome/oxo-flow/pull/482))
- **protected_output：** 在失败失效和 clean 中执行保护 (#462)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#462](https://github.com/Traitome/oxo-flow/pull/462))

### 维护 {#maintenance_14}

- AWS 旧版 tripwire 门禁——自我执行的建议豁免 (#688)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#688](https://github.com/Traitome/oxo-flow/pull/688))
- 记录 AWS 旧客户端建议暴露；对齐 deny.toml 忽略项 (#683)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#683](https://github.com/Traitome/oxo-flow/pull/683))
- 依赖卫生与版本单一来源 (#556) (#617)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#617](https://github.com/Traitome/oxo-flow/pull/617))
- **DAG：** 移除休眠的 detect_output_collisions 检查（W033 已取代它）（#485） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#485](https://github.com/Traitome/oxo-flow/pull/485))

### 其他变更 {#other-changes_5}

- 标记写入相同路径的规则间输出冲突 (W033) (#455)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#455](https://github.com/Traitome/oxo-flow/pull/455))
- 解决 featureCounts 链特异性误报、dry-run --cache-dir、试点摘要重复 (#442)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#442](https://github.com/Traitome/oxo-flow/pull/442))

### 重构 {#refactoring_4}

- **测试：** 提取 tests/common——统一 workspace_bin/spawn_server (#553) (#613)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#613](https://github.com/Traitome/oxo-flow/pull/613))

### 样式 {#styling}

- Cargo fmt (#503)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#503](https://github.com/Traitome/oxo-flow/pull/503))

### 测试 {#testing_4}

- **Web：** 覆盖 serve 入口与分享 base-path 规范化 (#672) (#687)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#687](https://github.com/Traitome/oxo-flow/pull/687))
- **Web：** OAuth 回调负路径、PG 503 契约、安全路由负例 (#554) (#614)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#614](https://github.com/Traitome/oxo-flow/pull/614))
- **ancient：** 固定显式文件时间——粗粒度文件系统写入顺序不等于 mtime 顺序 (#509)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#509](https://github.com/Traitome/oxo-flow/pull/509))

## [0.20.1] — 2026-09-24 {#0201-2026-09-24}

### 错误修复 {#bug-fixes_29}

- **安全：** 加固感知工作目录的 rm -rf 验证、环境检查显示、zstd 去重 (#440)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#440](https://github.com/Traitome/oxo-flow/pull/440))
- **开发体验：** 操作者清晰度——横幅 TTY 门禁、环境检查解析二进制、自解释 shell 警告 (#439)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#439](https://github.com/Traitome/oxo-flow/pull/439))
- **检查点：** #432——陈旧原因、真实 dry-run 标题、status --workdir、touch 覆盖 (#438)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#438](https://github.com/Traitome/oxo-flow/pull/438))
- **配置：** 配置覆盖为绝对路径时发现 input_groups 文件 (#425) (#431)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#431](https://github.com/Traitome/oxo-flow/pull/431))
- **依赖：** Sqlx 0.9——动态 SQL 的 AssertSqlSafe 审计注解 (#422)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#422](https://github.com/Traitome/oxo-flow/pull/422))
- **基准：** Criterion 0.8 弃用 black_box——使用 std::hint::black_box (#423)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#423](https://github.com/Traitome/oxo-flow/pull/423))

### 文档 {#documentation_23}

- 修复 SKILL 站点 URL、删除过期注意事项、增加 RHEL graphviz 安装 (#424)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#424](https://github.com/Traitome/oxo-flow/pull/424))

### 维护 {#maintenance_15}

- **依赖：** 在 1 个目录升级 npm-minor-patch 组，共 12 项 (#417)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#417](https://github.com/Traitome/oxo-flow/pull/417))
- **依赖：** 将 zstd 从 0.13.3 升级到 0.14.0 (#421)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#421](https://github.com/Traitome/oxo-flow/pull/421))
- **依赖：** 将 tower-http 从 0.6.11 升级到 0.7.1 (#413)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#413](https://github.com/Traitome/oxo-flow/pull/413))
- **依赖：** 将 bcrypt 从 0.17.1 升级到 0.19.3 (#420)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#420](https://github.com/Traitome/oxo-flow/pull/420))
- **依赖：** 将 criterion 从 0.5.1 升级到 0.8.2 (#419)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#419](https://github.com/Traitome/oxo-flow/pull/419))
- **依赖：** 在 1 个目录升级 cargo-minor-patch 组，共 4 项 (#418)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#418](https://github.com/Traitome/oxo-flow/pull/418))
- **依赖：** 将 toml_edit 从 0.22.27 升级到 0.25.15+spec-1.1.0 (#408)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#408](https://github.com/Traitome/oxo-flow/pull/408))
- **开发依赖：** 在 /frontend 将 @types/node 从 24.13.2 升级到 26.6.2 (#407)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#407](https://github.com/Traitome/oxo-flow/pull/407))
- **依赖：** Dependabot 分组 minor+patch 更新；忽略 typescript 7 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_6}

- 接受空字符串配置覆盖；丰富 CLI/样本表错误 (issue #430) (#437)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#437](https://github.com/Traitome/oxo-flow/pull/437))
- 允许对工作目录内路径执行 rm -rf 并支持绝对 out_dir (issue #428) (#436)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#436](https://github.com/Traitome/oxo-flow/pull/436))
- 从 conda/mamba 环境更新回退移除 --prune (issue #429) (#435)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#435](https://github.com/Traitome/oxo-flow/pull/435))
- 修复相对 --workdir 的路径解析 (issue #427) (#434)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#434](https://github.com/Traitome/oxo-flow/pull/434))

## [0.20.0] — 2026-09-23 {#0200-2026-09-23}

### 错误修复 {#bug-fixes_30}

- **依赖：** 完成 sha2 0.11 迁移——hmac 0.13、sha1 0.11、hex::encode 摘要 (#406)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#406](https://github.com/Traitome/oxo-flow/pull/406))
- **集群：** 真实调度器一致性——LSF 指令、OpenPBS 数组/轮询与验证框架 (#356)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#405](https://github.com/Traitome/oxo-flow/pull/405))
- **持续集成：** 发布路径检出固定到同步提交；dispatch 发布部署版本化文档 (#392)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#392](https://github.com/Traitome/oxo-flow/pull/392))

### 文档 {#documentation_24}

- **真实集群矩阵：** 整合活动设置经验 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_16}

- **依赖：** Dependabot 降为每月检查 ([@ShixiangWang](https://github.com/ShixiangWang))
- **开发依赖：** 在 /frontend 升级 @playwright/test (#404)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#404](https://github.com/Traitome/oxo-flow/pull/404))
- **依赖：** 将 crc32fast 从 1.5.1 升级到 1.5.2 (#401)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#401](https://github.com/Traitome/oxo-flow/pull/401))
- **依赖：** 将 sysinfo 从 0.38.4 升级到 0.39.6 (#400)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#400](https://github.com/Traitome/oxo-flow/pull/400))
- **依赖：** 在 /frontend 将 react-router-dom 从 7.18.3 升级到 7.18.4 (#399)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#399](https://github.com/Traitome/oxo-flow/pull/399))
- **依赖：** 将 md-5 从 0.10.6 升级到 0.11.0 (#397)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#397](https://github.com/Traitome/oxo-flow/pull/397))
- **依赖：** 在 /frontend 将 @codemirror/view 从 6.43.1 升级到 6.43.12 (#396)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#396](https://github.com/Traitome/oxo-flow/pull/396))
- **依赖：** 将 uuid 从 1.26.0 升级到 1.26.1 (#395)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#395](https://github.com/Traitome/oxo-flow/pull/395))
- **知识库：** 2026-09-16 自动知识刷新 (#394)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#394](https://github.com/Traitome/oxo-flow/pull/394))

### 重构 {#refactoring_5}

- 辅助函数去重、精简死代码、文档与 UI/i18n 一致性 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.19.0] — 2026-09-16 {#0190-2026-09-16}

### 文档 {#documentation_25}

- 全面审计修复与修复不稳定 Web 测试数据库初始化 (#379)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#379](https://github.com/Traitome/oxo-flow/pull/379))

### 维护 {#maintenance_17}

- **依赖：** tera 1 → 2 (#391)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#391](https://github.com/Traitome/oxo-flow/pull/391))
- **依赖：** aes-gcm 0.10 → 0.11 (#390)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#390](https://github.com/Traitome/oxo-flow/pull/390))
- **依赖：** /frontend lucide-react 1.18.0 → 1.45.0 (#389)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#389](https://github.com/Traitome/oxo-flow/pull/389))
- **依赖：** async_zip 0.0.17 → 0.0.19 (#388)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#388](https://github.com/Traitome/oxo-flow/pull/388))
- **依赖：** /frontend @xyflow/react 12.11.3 → 12.11.6 (#387)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#387](https://github.com/Traitome/oxo-flow/pull/387))
- **依赖：** base64 0.22.1 → 0.23.1 (#386)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#386](https://github.com/Traitome/oxo-flow/pull/386))
- **开发依赖：** /frontend eslint 10.5.0 → 10.10.0 (#385)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#385](https://github.com/Traitome/oxo-flow/pull/385))
- **依赖：** nix 0.30.1 → 0.31.3 (#384)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#384](https://github.com/Traitome/oxo-flow/pull/384))
- **依赖：** /frontend react-router-dom 7.18.2 → 7.18.3 (#383)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#383](https://github.com/Traitome/oxo-flow/pull/383))
- **开发依赖：** /frontend globals 17.6.0 → 17.12.0 (#381)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#381](https://github.com/Traitome/oxo-flow/pull/381))
- **依赖：** 升级 actions/checkout (#378)  ([@dependabot[bot]](https://github.com/dependabot[bot])) ([#378](https://github.com/Traitome/oxo-flow/pull/378))
- **依赖：** 为 Dependabot 增加 cargo 与 npm 生态 (#377)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#377](https://github.com/Traitome/oxo-flow/pull/377))
- **持续集成：** 所有 actions 升级到 node24 主版本并增加 Dependabot (#376)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#376](https://github.com/Traitome/oxo-flow/pull/376))

## [0.18.2] — 2026-09-15 {#0182-2026-09-15}

### 错误修复 {#bug-fixes_31}

- **引擎：** #374 通配符/when 门禁语义与 #375 UX（lint 噪声、警告泛滥、input_groups） ([@ShixiangWang](https://github.com/ShixiangWang))
- **画廊：** 08 bismark 链——--basename/--multicore 冲突与去重输出路径 (#357) (#372)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#372](https://github.com/Traitome/oxo-flow/pull/372))
- **运行：** 逐并行组 -j 建议——按各波次最重规则评估 (#361) (#369)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#369](https://github.com/Traitome/oxo-flow/pull/369))
- **环境：** Pixi 包装必须将完整命令放入 pixi run (#354) (#367)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#367](https://github.com/Traitome/oxo-flow/pull/367))
- **基准：** parsing_bench 配对夹具增加必需 pair_id (#360) (#366)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#366](https://github.com/Traitome/oxo-flow/pull/366))

### 文档 {#documentation_26}

- **工作流格式：** 记录目录输出（尾随斜杠惯例） ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_23}

- **集群：** 直线 scatter 链的逐元素 aftercorr 链 (#371)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#373](https://github.com/Traitome/oxo-flow/pull/373))

### 维护 {#maintenance_18}

- **依赖：** rustls 0.23.43 → 0.23.45 (RUSTSEC-2026-0285) ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_7}

- 提交 -j 建议评估框架与结果 (#361) (#370)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#370](https://github.com/Traitome/oxo-flow/pull/370))
- **AI：** 完成解释基准——dry-run 界面、12 个种子、负对照、三个提供商 (#359) (#365)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#365](https://github.com/Traitome/oxo-flow/pull/365))
- **AI：** 种子失败解释基准；将规则结果与 stderr 输入 report --ai (#359) (#364)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#364](https://github.com/Traitome/oxo-flow/pull/364))

### 样式 {#styling_1}

- Cargo fmt（修复 250bacff/e89ffd8 的 CI） ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_5}

- **Web：** 生产规模 SSE 压力配置——64 次运行、8 个订阅者、慢使用方 (#363) (#368)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#368](https://github.com/Traitome/oxo-flow/pull/368))

## [0.18.1] — 2026-09-12 {#0181-2026-09-12}

### 错误修复 {#bug-fixes_32}

- **AI：** 模型轴测试框架校准、降级交付、传输加固、探索预算提醒 (#353)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#353](https://github.com/Traitome/oxo-flow/pull/353))
- **核心：** 内联 conda 包列表通过 conda-forge 通道安装 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 可执行内联 conda 包列表与确定性门禁修复（生成通过率 83% → 98%） (#352)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#352](https://github.com/Traitome/oxo-flow/pull/352))
- **AI：** 完成统一生成测试框架——提供商隔离、结构化错误路径、预算默认、文档 (#350)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#350](https://github.com/Traitome/oxo-flow/pull/350))
- **测试：** 驱动 sbatch 缺失测试与环境无关 (#348)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#348](https://github.com/Traitome/oxo-flow/pull/348))
- **AI：** 提高 Anthropic 思考后端 max_tokens 上限；增加生成前沿基准 (#345)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#345](https://github.com/Traitome/oxo-flow/pull/345))
- **调度器：** ready_rules 将计划中不存在的依赖视为已满足 (#346)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#346](https://github.com/Traitome/oxo-flow/pull/346))

### 功能 {#features_24}

- **AI：** 可选科学家团队配置，带消融驱动守卫；前沿意图扩展 (#351)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#351](https://github.com/Traitome/oxo-flow/pull/351))
- **AI：** 流水线生成统一到一个智能体与编排测试框架 (#349)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#349](https://github.com/Traitome/oxo-flow/pull/349))

## [0.18.0] — 2026-09-09 {#0180-2026-09-09}

### 错误修复 {#bug-fixes_33}

- 全仓库扫描修复——文档、脚本、配置、前端类型 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全仓库审计修复——全部 CRITICAL/HIGH 与确认 MEDIUM/LOW 发现 (#343)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#343](https://github.com/Traitome/oxo-flow/pull/343))
- **运行：** 目标计划的逐输出 OR 死节点传播 (#341)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#341](https://github.com/Traitome/oxo-flow/pull/341))
- **运行：** 第二轮审查——参考规范化、所有者前缀缓存、快速失败 ([@ShixiangWang](https://github.com/ShixiangWang))
- **评估：** 修复工具金标准集中 27 个失效来源 URL (#172)  ([@ShixiangWang](https://github.com/ShixiangWang))
- 为剩余 BenchmarkRecord 测试构造增加 recorded_as ([@ShixiangWang](https://github.com/ShixiangWang))
- 处理 #335 审查发现（W032 正则、serde 错误、F-1 基准标记、missing_inputs 文档） ([@ShixiangWang](https://github.com/ShixiangWang))
- **基准：** suite.py 接受 --iterations，使用 [rules.resources] (W025) ([@ShixiangWang](https://github.com/ShixiangWang))
- **基准：** 比较测试框架实际运行三个引擎 (#67)  ([@ShixiangWang](https://github.com/ShixiangWang))
- **地铁：** 引擎渲染修复——终止目标线路、单行合并标签与 +N 计数 (#334)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#334](https://github.com/Traitome/oxo-flow/pull/334))
- **地铁：** 合并分区第二行列出完整模块名 (#332)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#332](https://github.com/Traitome/oxo-flow/pull/332))
- **显示：** 可读配置描述与模块地图名称 (#329)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#329](https://github.com/Traitome/oxo-flow/pull/329))
- **Web：** 接线契约 CreateRunRequest、OpenAPI requestBody、空请求体暂停/恢复 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 评估发现 F-1/F-2/F-3——恢复最新记录、默认运行分块清理、验证通配符警告 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_27}

- 修复 contributing.md 不稳定测试区段损坏的代码围栏 ([@ShixiangWang](https://github.com/ShixiangWang))
- **图：** 合并分区显示现在为两行，而非 + 连接 (#333)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#333](https://github.com/Traitome/oxo-flow/pull/333))
- **图：** 阅读语义——偏离线路、独立链、合并循环 (#330)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#330](https://github.com/Traitome/oxo-flow/pull/330))
- 修复 W032 锚点到配置区段 slug ([@ShixiangWang](https://github.com/ShixiangWang))
- 澄清 CLI 与 Web 运行的 status --timing 数据来源 ([@ShixiangWang](https://github.com/ShixiangWang))
- 记录评估发现行为——W032 lint、验证通配符警告、类型化运行契约 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_25}

- **运行：** 接受不带 gh: 前缀的 owner/repo 简写 ([@ShixiangWang](https://github.com/ShixiangWang))
- **地铁：** 两行合并分区显示与避免规范色相 (#331)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#331](https://github.com/Traitome/oxo-flow/pull/331))
- **图：** 生产就绪图子命令——格式矩阵、地铁润色 (#328)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#328](https://github.com/Traitome/oxo-flow/pull/328))
- **lint：** W032 标记未声明 sensitive 的秘密样配置键 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 配置注释组传播与 include 树描述合并 (#326)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#326](https://github.com/Traitome/oxo-flow/pull/326))
- **图：** 地铁粒度阶梯——process 与 module 层、拓扑站点 (#325)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#325](https://github.com/Traitome/oxo-flow/pull/325))

### 其他变更 {#other-changes_8}

- 完成金标准集审查——注释 257 行，接受修正行 ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_6}

- **发布：** 版本同步脚本单一来源 (#344)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#344](https://github.com/Traitome/oxo-flow/pull/344))

### 样式 {#styling_2}

- 插入 recorded_as 后运行 Rustfmt ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.17.2] — 2026-09-05 {#0172-2026-09-05}

### 错误修复 {#bug-fixes_34}

- W021 脚本边警告只报告一次，而非每规则一次 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 在 #246 样本域交集中保留 _REP<n> 后缀组键 ([@ShixiangWang](https://github.com/ShixiangWang))
- 限制 docker --cpus 到主机 CPU；在来源证明标记已清理 transform 分块 ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 加固 SLURM 生命周期并精简集群 CLI ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_6}

- **发布：** 制品下载模式修复为单通配符 ([@ShixiangWang](https://github.com/ShixiangWang))
- **发布：** 制品下载跳过 dockerbuild 构建记录 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_28}

- **图：** 描述 #318 后地铁阶段层与模块命名空间分区 ([@ShixiangWang](https://github.com/ShixiangWang))
- 根据 v0.17.1 实测在技能 QC 阶段增加 transform 清理注意事项 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复技能门禁语法；增加 tx-ubuntu 实测版本注意事项 ([@ShixiangWang](https://github.com/ShixiangWang))
- 增加 AI 智能体技能 (SKILL.md)，含站点导航与元数据扩展 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_26}

- Lint W031——使用方无条件展开 when 门禁生产者输出时警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 地铁图——模块分区、阶段线路、used_by 展开通道 (#318)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#318](https://github.com/Traitome/oxo-flow/pull/318))
- 增加 regex_extract(path, pattern, group?) 运行时 when 函数 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.17.1] — 2026-09-03 {#0171-2026-09-03}

### 错误修复 {#bug-fixes_35}

- 为 CI 清单冒烟测试恢复 checkout (#310)  ([@Copilot](https://github.com/Copilot)) ([#310](https://github.com/Traitome/oxo-flow/pull/310))
- docker-publish-release 中 GITHUB_ENV 写入对同一步不可见 (#304)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#304](https://github.com/Traitome/oxo-flow/pull/304))
- 将 output_pattern 作为 [[values]] 扇出触发器扫描 (#296) (#302)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#302](https://github.com/Traitome/oxo-flow/pull/302))

### 持续集成/持续交付 {#cicd_7}

- 原生多架构 Docker 发布（移除 QEMU 开销） (#307)  ([@Copilot](https://github.com/Copilot)) ([#307](https://github.com/Traitome/oxo-flow/pull/307))

### 文档 {#documentation_29}

- 修复 schema 幽灵键、环境检查协议与首页声明 (#306)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#306](https://github.com/Traitome/oxo-flow/pull/306))
- 对照源码和实时 CLI 全面审计 docs/guide 准确性 (#305)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#305](https://github.com/Traitome/oxo-flow/pull/305))
- 重建系统架构参考 (#303)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#303](https://github.com/Traitome/oxo-flow/pull/303))

### 其他变更 {#other-changes_9}

- 将 `eval/` 加固为感知试验、审查门控的 AI 基准框架（#309） ([@Copilot](https://github.com/Copilot)) ([#309](https://github.com/Traitome/oxo-flow/pull/309))
- 将 GitHub CI 重构为可复用、制品驱动工作流 (#308)  ([@Copilot](https://github.com/Copilot)) ([#308](https://github.com/Traitome/oxo-flow/pull/308))

## [0.17.0] — 2026-09-02 {#0170-2026-09-02}

### 错误修复 {#bug-fixes_36}

- 关闭 #299（-t when 门禁裁剪）与 #300（conda 环境诊断） (#301)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#301](https://github.com/Traitome/oxo-flow/pull/301))
- 解决 #297 全部九项审查后续（Web/CLI/CI） (#298)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#298](https://github.com/Traitome/oxo-flow/pull/298))
- **持续集成：** 组织 PR 阻断时知识刷新仍可继续 (#291)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#291](https://github.com/Traitome/oxo-flow/pull/291))
- 信号清理检查点损坏、desktop 打开器注入、OCI 版本标签 (#294)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#294](https://github.com/Traitome/oxo-flow/pull/294))
- **核心：** 弥合 expand when 门禁、发现、expand_inputs 的计划/执行缺口 (#293)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#293](https://github.com/Traitome/oxo-flow/pull/293))
- **发布：** sync-version 补丁遗漏 desktop crate 与 SPA 版本；统一 macOS 打包 (#292)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#292](https://github.com/Traitome/oxo-flow/pull/292))
- **持续集成：** 发布 Docker 镜像验证；以原始资产名验证 tarball (#285)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#285](https://github.com/Traitome/oxo-flow/pull/285))
- **持续集成：** ghcr.io 镜像路径转小写（所有者 Traitome 被拒） ([@ShixiangWang](https://github.com/ShixiangWang))
- #276 生命周期审计——替换下限、渲染命令守卫、来源证明、发布、Web 输入、UX (#278)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#278](https://github.com/Traitome/oxo-flow/pull/278))
- **发布：** Docker rust:1.92-slim 低于 MSRV 1.98；增加 docker-build CI 门禁 (#277)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#277](https://github.com/Traitome/oxo-flow/pull/277))
- **核心：** [[values]] 扇出也触发于 expand_inputs 引用 (#268 item 1) (#269)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#269](https://github.com/Traitome/oxo-flow/pull/269))
- **核心：** 科学预检跳过 when 关闭规则 (#263) (#264)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#264](https://github.com/Traitome/oxo-flow/pull/264))
- **核心：** 无 slurmdbd 集群的 SLURM 结算仍可用 (#244) (#261)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#261](https://github.com/Traitome/oxo-flow/pull/261))
- **核心、命令行：** 目标运行 (-t) 对实例化 DAG 求闭包 (#247) (#259)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#259](https://github.com/Traitome/oxo-flow/pull/259))
- **命令行：** 检查点快照与当前运行配置漂移时警告 (#243) (#257)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#257](https://github.com/Traitome/oxo-flow/pull/257))
- **核心：** when 中 file_exists() 基于 base_dir 而非进程 cwd (#241) (#256)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#256](https://github.com/Traitome/oxo-flow/pull/256))
- 12 角色画像审计修复——CRITICAL 波次（RCE/字面通配符/集群依赖门禁） (#251)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#251](https://github.com/Traitome/oxo-flow/pull/251))
- **核心：** 空 values 的 Cartesian_expand 返回空积 (#254) (#253)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#253](https://github.com/Traitome/oxo-flow/pull/253))
- **核心：** Input_groups 裁剪声明样本集之外的组键 (#246) (#248)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#248](https://github.com/Traitome/oxo-flow/pull/248))
- **核心：** 计划期 when 评估前烘焙 {meta.*} (#239)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#239](https://github.com/Traitome/oxo-flow/pull/239))
- **核心：** 重复通配符幽灵实例守卫与配对 when 拼写警告 (#238)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#238](https://github.com/Traitome/oxo-flow/pull/238))
- **AI：** FetchUrlTool SSRF 守卫——每一跳阻断内部地址空间 (#223)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#223](https://github.com/Traitome/oxo-flow/pull/223))
- **核心：** 进入 shell 的通配符值采用安全字符默认 (#226)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#226](https://github.com/Traitome/oxo-flow/pull/226))
- **命令行：** batch/pull 健壮性——TOML 安全转义、有界下载、优雅 join 错误 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 卸载/停止时中止 ChatUI 流——不泄漏 fetch 或浪费 token ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** serve 路径同样执行认证边界 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 限制提供商延迟、遵守 UTF-8、恢复承诺备份 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 加固认证边界，移除服务器任务 panic 路径 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 报告生成器在区段过滤器下不再 panic ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 关闭 shell 注入缺口与调度器 panic 路径 ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_8}

- **前端：** npm audit 门禁；移除重复 playwright 依赖；当前零建议 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_30}

- 修复报告/Web 参考页三项漂移发现 (#295)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#295](https://github.com/Traitome/oxo-flow/pull/295))
- Web-api.md 覆盖所有实时路由；AGENTS.md 环境表补齐认证/开发/限制 (#270)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#270](https://github.com/Traitome/oxo-flow/pull/270))
- Wildcard.* 词汇范围、references 仅外部、{meta} 缺失守卫惯例 (#250)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#250](https://github.com/Traitome/oxo-flow/pull/250))
- 计划期 file_exists 语义与中止兄弟恢复说明 (#242) (#245)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#245](https://github.com/Traitome/oxo-flow/pull/245))
- Output_pattern——全实例门禁与恢复部分域重放交互 (#236)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#236](https://github.com/Traitome/oxo-flow/pull/236))
- **智能体：** 按实际描述分页方案，而非想象统一信封 ([@ShixiangWang](https://github.com/ShixiangWang))
- 清除过期版本标记；将 bioconda 计数固定到来源 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 AGENTS.md、README 和指南与代码重新同步 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_27}

- 数据依赖 DAG 裁剪——运行时产生文件的 when 门禁 (#282) (#289)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#289](https://github.com/Traitome/oxo-flow/pull/289))
- 表列作为组元数据——长读长维度 (#283) (#288)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#288](https://github.com/Traitome/oxo-flow/pull/288))
- **报告：** 规则附加说明与 MultiQC 风格聚合收集器 (#281) (#287)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#287](https://github.com/Traitome/oxo-flow/pull/287))
- **引擎：** nf-core 风格 versions.yml——声明软件导出与报告区段 (#280) (#286)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#286](https://github.com/Traitome/oxo-flow/pull/286))
- **桌面：** 原生窗口桌面 shell (wry + tao)——macOS 应用不再打开浏览器 (#279)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#279](https://github.com/Traitome/oxo-flow/pull/279))
- **发布：** 专用 Docker 发布通道——预构建二进制、多架构 (#284)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#284](https://github.com/Traitome/oxo-flow/pull/284))
- **核心：** [defaults] time_limit——每规则默认墙钟时间 (#266)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#266](https://github.com/Traitome/oxo-flow/pull/266))
- **核心：** [[values]] values_from——配置驱动扇出维度 (#265)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#265](https://github.com/Traitome/oxo-flow/pull/265))
- **核心、命令行：** 将 [webhook] 接入运行路径——工作流事件 (#227 item 1) (#262)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#262](https://github.com/Traitome/oxo-flow/pull/262))
- **核心：** input_groups 模式中的 Glob `*`——区段局部通配符（#246）（#260） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#260](https://github.com/Traitome/oxo-flow/pull/260))
- **核心：** when 条件 len()——列表非空门禁 (#252) (#255)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#255](https://github.com/Traitome/oxo-flow/pull/255))
- **核心：** 通过 environment gpus 字段实现 Docker GPU 透传 (#240)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#240](https://github.com/Traitome/oxo-flow/pull/240))
- **核心：** 配对级 `when` 门禁与 input_groups E003 豁免（#237） ([@ShixiangWang](https://github.com/ShixiangWang)) ([#237](https://github.com/Traitome/oxo-flow/pull/237))
- **核心：** 运行时发现输出扇出 (output_pattern) (#235)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#235](https://github.com/Traitome/oxo-flow/pull/235))
- **核心：** 逐样本 metadata_file、{meta.*} 占位符、元数据 group_by (issue #227) (#234)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#234](https://github.com/Traitome/oxo-flow/pull/234))
- **核心：** 逐样本多文件分组原语 (input_groups) (#231)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#231](https://github.com/Traitome/oxo-flow/pull/231))
- **核心：** 工作流级 on_complete/on_error 终止钩子 (#229)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#229](https://github.com/Traitome/oxo-flow/pull/229))
- **Web：** PostgreSQL 上所有 /api/runs 端点的路由层 503 边界 (#207 phase 1 completion) (#228)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#228](https://github.com/Traitome/oxo-flow/pull/228))
- **Web：** 在 OXO_FLOW_MASTER_KEY 下静态加密 AI 提供商密钥 (#225)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#225](https://github.com/Traitome/oxo-flow/pull/225))
- **Web：** POST /api/runs 专用滑动窗口限流 (#224)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#224](https://github.com/Traitome/oxo-flow/pull/224))
- **Web：** PostgreSQL 部署运行执行的结构化 503 边界 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 逐路由错误边界——单页崩溃不再重置 SPA ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_19}

- **知识库：** 2026-09-01 自动知识刷新 (#290)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#290](https://github.com/Traitome/oxo-flow/pull/290))
- **核心：** 死代码清理——移除未用类型、变体、辅助函数与 globset 依赖 (#268 item 3) (#273)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#273](https://github.com/Traitome/oxo-flow/pull/273))
- **构建：** 固定工具链升级 Rust 1.98.0，更新锁文件 ([@ShixiangWang](https://github.com/ShixiangWang))
- **仓库：** 收紧卫生规范，对齐本地门禁与 CI ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_3}

- **Web：** 将同步文件 I/O 移出异步运行时 (#268 item 4, web minor) (#275)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#275](https://github.com/Traitome/oxo-flow/pull/275))
- **核心：** RSS 采样共享子树遍历；基于视图的新鲜度校验和 (#268 item 4) (#274)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#274](https://github.com/Traitome/oxo-flow/pull/274))
- **核心：** 将循环不变 config_values 克隆提升到展开循环外 (#268 item 4) (#272)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#272](https://github.com/Traitome/oxo-flow/pull/272))

### 重构 {#refactoring_7}

- **核心：** 将 config.rs（9046 行）拆分为 config/ 领域树 (#230)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#230](https://github.com/Traitome/oxo-flow/pull/230))

### 测试 {#testing_6}

- 4 个已验证不稳定测试的根因修复 (#268 item 2) (#271)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#271](https://github.com/Traitome/oxo-flow/pull/271))
- **持续集成：** 不稳定测试治理——信号宽限窗口与有上限重试 (#249) (#258)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#258](https://github.com/Traitome/oxo-flow/pull/258))
- **核心：** 断言推断 input_groups DAG 边；记录目录模式生产者说明 (#233)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#233](https://github.com/Traitome/oxo-flow/pull/233))
- **Web：** PG 运行边界契约、能力矩阵、审计降级 (#232)  ([@ShixiangWang](https://github.com/ShixiangWang)) ([#232](https://github.com/Traitome/oxo-flow/pull/232))

## [0.16.0] — 2026-08-27 {#0160-2026-08-27}

### 错误修复 {#bug-fixes_37}

- **核心：** 配置开关不再使门控条件未变化的 only-when 规则失效 (#198) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** when 条件中未绑定的通配符键现在求值为 false（此前为宽松的 true）(#199) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#199](https://github.com/Traitome/oxo-flow/pull/199))
- **命令行：** 后台运行日志不再包含 ANSI 转义字符，且已去重 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心+命令行+Web：** 可靠性审计 #194——原子检查点、单写入者运行日志、SIGTERM 优雅退出、叙述与事件归档、校验和复用、轮转、清理 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Metro 导出——提高阶段推断准确性，并增加阶段循环中断 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 转义 Mermaid/metro 语法元字符，并修复 metro 缩进 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Singularity：** 将 % 编码的 HTTP URI 拉取到引擎派生的产物名称中 ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 修复 Bwa read-group CL 损坏、各工具严格度标志，以及 14/15 个复制粘贴错误 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决问题 #181 的代码质量、文档和前端清理事项 ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** 标签推送发布时，将标签重新指向已同步的提交 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 用户画像评审——国际化缺口、TypeScript 修复、CSV 导出、lint ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 跳过键为空的每用户 AI 提供商记录 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 在多轮智能体循环中回传 DeepSeek reasoning_content ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 用户画像发现的无障碍/触控/用户体验问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 用户画像发现的 AI/国际化/API 文档问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 用户画像发现的后端正确性问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 使用原始规范重新标记 quay 回退镜像 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 模板命令 -o 将末尾斜杠视为目录意图 ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 容器镜像引用必须存在，且带有注册表限定名 ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 补全示例库——09/11/14/15 的辅助文件、05 中真实的 BWA-MEM2、模板复制辅助文件 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心+命令行：** 解决活动审计问题 #159 #162 #163 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 缓存命中的环境在磁盘上重新验证；环境消失时使其失效并重建 ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** Linux 桌面安装包增加应用菜单入口和图标（deb/rpm/AppImage） ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** 桌面应用图标、启动器入口、临时代码签名 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 帮助文本漂移、license --json 机器输出，以及 4 行文档表格（9c 文档一致性审计） ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 开发模式登录角色与账户一致；删除不存在的 serve --json 文档行 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用户画像测试的低优先级长尾——ENOENT 标注、dry-run E011 注解、集群状态保护、文档漂移 (#142) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** #142 H5/M4/M5——transform 必需属性继承、profile max_array_size、逐元素数组日志 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用户画像测试发现 #142——静默失败陷阱、审计路径错误、文档批次 ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_9}

- **文档：** 在 mike 部署间保留落地页和静态资源；落地页链接指向 /latest/ ([@ShixiangWang](https://github.com/ShixiangWang))
- **文档：** 基于 mike 的文档版本管理（issue #176） ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_31}

- 持久性保证、cache_key 语义、敏感信息掩码形式 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在图命令文档中提及 nf-metro 在线演练场 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将全部 traitome.github.io 链接从 /documentation/ 改为 /latest/（README + ai_status + 落地页） ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 web-api.md 中记录 API 认证方案 ([@ShixiangWang](https://github.com/ShixiangWang))
- 同步 Web 参考文档与服务/运行时变更 ([@ShixiangWang](https://github.com/ShixiangWang))
- 环境使用指南的工作原理体现按内容哈希命名环境 ([@ShixiangWang](https://github.com/ShixiangWang))
- **运行：** 澄清 --background 范围——集群运行继承该选项，dry-run 和其他命令有意不继承（#158 后续） ([@ShixiangWang](https://github.com/ShixiangWang))
- **指南：** 在贡献指南中记录 web_role_matrix + web_integration 测试目标 ([@ShixiangWang](https://github.com/ShixiangWang))
- **lint：** 修复两个指向 workflow-format.md 的失效相对链接 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_28}

- **集群：** 记录集群作业的实际成本 ([@andrewbudge](https://github.com/andrewbudge))
- **核心：** Wildcard.<key> 占位符在 shell 中渲染 (#201) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#201](https://github.com/Traitome/oxo-flow/pull/201))
- **核心：** Optional="any" 替代输入模式 + 跳过状态向依赖规则传播 (#200) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#200](https://github.com/Traitome/oxo-flow/pull/200))
- **核心,命令行：** 问题 #194 第二轮——内容缓存、原子移动、上传验证、掩码变体、运行中清单检查 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 容器注册表镜像映射（OXO_REGISTRY_MIRRORS） (#192) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#192](https://github.com/Traitome/oxo-flow/pull/192))
- **核心：** 通配符作用域 when——Snakemake 风格的逐样本 DAG 变形 (#187) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#187](https://github.com/Traitome/oxo-flow/pull/187))
- **命令行：** 增加 mermaid 和 metro 图导出格式 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成问题 #67 的后续事项——SSE 广播验证 + 环境与 AI 匹配测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **界面：** 系统化视觉打磨、共享 Modal/StatCard、无障碍 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 优化 HTTP 服务层 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 知识覆盖——R/Bioconductor 分析工具现已纳入 bioconda 表 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Docker 后端针对裸镜像名称重试 quay.io/biocontainers ([@ShixiangWang](https://github.com/ShixiangWang))
- **评估：** 三层 AI 评估基准——黄金 CSV、采集/运行器框架、知识依据守护 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 知识新鲜度框架——仓库内生成器、实时同步、每月自动刷新 (#153) ([@ShixiangWang](https://github.com/ShixiangWang))
- 后台运行 + 共享工作流经过验证的并发复用 (#158) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 残留占位符守护——渲染后命令中仍未解析的 {sample}/{config.*}/… 会发出醒目警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 易用性改进——0 字节输出警告、W021 脚本边缘 lint、磁盘预检 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 内容相同的参考路径迁移会跳过重建 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_20}

- 将 main 合并到 feat/web-ui-optimization ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 CLI 工作流模式与文档副本同步，并在 make ci 中增加漂移门禁 ([@ShixiangWang](https://github.com/ShixiangWang))
- 重新触发持续集成（第二次） ([@ShixiangWang](https://github.com/ShixiangWang))
- 在干净的豁免提交上重新触发持续集成 ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_4}

- **前端：** 编辑器面板懒加载、并行加载运行、客户端加固 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 修复运行时热点和 API 契约漂移 ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_3}

- Cargo fmt ([@ShixiangWang](https://github.com/ShixiangWang))
- Cargo fmt ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 删除 H5 继承测试中重复的 #[test] 属性 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_7}

- **命令行：** empty_checkpoint 新鲜度测试使用确定性修改时间 (#193) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#193](https://github.com/Traitome/oxo-flow/pull/193))
- **Web：** 修复所有权隔离测试的不稳定性——放慢运行速度，使管理员取消操作落在运行中 ([@ShixiangWang](https://github.com/ShixiangWang))
- **端到端：** 在依赖 AI 的测试规范中模拟 AI 配置 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复环境名称哈希测试（同名规范使用不同目录）+ 带后缀的普通名称预期 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 部署 + 三角色模拟矩阵 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.14.1] — 2026-08-22 {#0141-2026-08-22}

### 错误修复 {#bug-fixes_38}

- **信息测试：** 删除与环境耦合的 git_remote 断言（#136 发现 29） ([@ShixiangWang](https://github.com/ShixiangWang))
- 审计 #136 第二层级——Web 取消完整性、等待循环竞态、低优先级长尾 (#136) ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 解决 #136 的 H 类问题——数组分块、非 SLURM 轮询、上限语义、提交时检查点 ([@ShixiangWang](https://github.com/ShixiangWang))
- V0.13.1→v0.14.0 审计修复——派发回归、日志掩码、核心安全、持续集成发布完整性（#136） ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** keep-going 改变调度而不改变判定——必需规则失败时以非零状态退出 (#133) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 中止时终止运行中的规则进程——不再产生孤儿进程 (#131) ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_32}

- 集群公平性——优先级配合老化机制、运行中取消、等待可见性边界（#134 后续） ([@ShixiangWang](https://github.com/ShixiangWang))
- DAG 引擎——FIFO 获取资源使优先级饥饿不可能发生（保证） ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_29}

- **核心：** 集群驱动程序通过公平派发老化机制尊重优先级 (#134) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** FIFO 门控的资源获取——100% 无饥饿保证 (#123) ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_8}

- 更新第四个 keep-going 退出码为 0 的位置（report --failed 测试框架） ([@ShixiangWang](https://github.com/ShixiangWang))
- 断言进程已死亡，而不是 PID 文件——#118 会合法删除该文件 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 对日志测试串行化进程全局运行日志槽 ([@ShixiangWang](https://github.com/ShixiangWang))
- 二分定位仅持续集成环境的中止测试失败——10 秒窗口 + panic 时输出详细运行日志 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在中止测试断言失败时显示运行的标准错误 ([@ShixiangWang](https://github.com/ShixiangWang))
- 扩大中止测试余量——在缓慢的持续集成运行器上，慢规则必须先于坏规则启动 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.14.0] — 2026-08-21 {#0140-2026-08-21}

### 文档 {#documentation_33}

- DAG 引擎——公平派发防止资源饥饿（老化 + 提交上限） ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_30}

- **命令行：** 公平派发——优先级老化 + -j 提交上限；lint W019 空输出 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 资源池等待诊断——说明等待中的规则需要什么，以及谁占用着资源 ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_8}

- **命令行：** 将 age_ready_list 提取为纯函数并进行单元测试 ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_4}

- **命令行：** 改写 age_ready_list 文档以满足 clippy doc_lazy_continuation ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.13.1] — 2026-08-21 {#0131-2026-08-21}

### 错误修复 {#bug-fixes_39}

- **Web：** 取消操作验证进程组确实死亡；消除 web_integration 测试族的不稳定性 (#120) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 使失败规则的输出失效，确保陈旧文件永远不会导致重跑被跳过 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 在 conda run 包装器内将 conda 环境的 bin 放在 PATH 首位 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** conda run --no-capture-output 消除捕获轮询挂起 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** [[pairs]] 成员馈入合并后的 config.samples_list ([@ShixiangWang](https://github.com/ShixiangWang))
- **引用：** 使用文档记载的检查点路径，并持久化旧版采用状态 ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 新依赖不再使驱动程序停滞 ([@andrewbudge](https://github.com/andrewbudge))
- **核心：** Singularity 初始化仅在 SIF 不存在时拉取——拉取拒绝覆盖 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Docker 初始化仅在镜像不存在时拉取——共享同一镜像的并发规则会在守护进程中竞态 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Docker 初始化仅在镜像不存在时拉取——共享同一镜像的并发规则会在守护进程中竞态 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成 #99 评审缺口——集群掩码/B2 对齐、AI 恢复目标、错误路径掩码 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 提升仅含敏感信息的内联配置优先级；规则 `required` 默认为 true ([@ShixiangWang](https://github.com/ShixiangWang))
- **通配符：** 将扇出值替换到脚本和钩子字段中 ([@ShixiangWang](https://github.com/ShixiangWang))
- **引用：** 在引用指纹中守护来源内容 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 容器 cgroup 上限以物理内存为基准——交换空间计入调度，但不计入 cgroup ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 超时诊断从锁文件读取持有者 PID ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 按环境加创建锁并设置有限等待——不再全局串行化 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** {effective_memory_mb} 仍仅表示内存——交换空间计入调度，但不用于工具规格 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 冷缓存重新运行初始化前验证现有 conda 环境 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 将 docker/singularity cgroup --memory 限制到机器总内存 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 环境初始化期间导出基础 conda CA 证书包 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 绝不推断规则到自身的边 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 在 DAG 边匹配前展开 {config.x} 占位符 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 容器规则在可用时使用镜像内的 bash；目录创建错误具有确定性 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 在引用构建命令中渲染 {source} ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 按环境键串行化 conda 环境初始化 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 初始化后验证 conda 环境；修复损坏的环境 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 共享输出字符串在 DAG 中连接每一个生产者 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** DAG 模板图包含 expand_inputs 数据流边 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 为初始化派生 conda 环境名称，而不仅仅用于包装 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 钳制超出容量的规则请求，而非快速失败 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 确定性解析嵌套 {config.x} 引用 (#88) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#88](https://github.com/Traitome/oxo-flow/pull/88))
- **AI：** 统一 AI 配置路径 + 准确的提供商标签 ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_10}

- 启用 workflow_dispatch 来驱动完整发布流水线 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 端到端 webServer 超时 + 功能统一预热修复 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_34}

- **自述文件：** Bioconda 版本徽章 + 系统化刷新徽章 ([@ShixiangWang](https://github.com/ShixiangWang))
- **运行：** 修复 --module 章节中粘连的标题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **运行：** 记录集群提交中的自动作业数组 (#74 阶段 3) ([@ShixiangWang](https://github.com/ShixiangWang))
- **工作流格式：** 讲解聚合惯用法——expand_inputs + {input} ([@ShixiangWang](https://github.com/ShixiangWang))
- 记录敏感信息掩码和 required=false 出错继续语义 ([@ShixiangWang](https://github.com/ShixiangWang))
- 记录脚本/钩子扇出替换和引用内容守护 ([@ShixiangWang](https://github.com/ShixiangWang))
- **运行：** 澄清 profile 名称本身没有内置含义 ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 16 秒运行说明——激活 QIIME2 环境，删除不存在的 --profile conda ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 在学习路径中补充缺失的第 16 个工作流 ([@ShixiangWang](https://github.com/ShixiangWang))
- 清除过时的根目录文档内容（README 示例库、路线图、限制、发布、智能体、安全） ([@ShixiangWang](https://github.com/ShixiangWang))
- 按环境加创建锁并设置有限等待 ([@ShixiangWang](https://github.com/ShixiangWang))
- 资源上限计入交换空间（--max-memory 固定为内存） ([@ShixiangWang](https://github.com/ShixiangWang))
- 容器 --memory 钳制 + 环境初始化前验证行为 ([@ShixiangWang](https://github.com/ShixiangWang))
- 根据实际活动审计发现加固中国镜像指南 ([@ShixiangWang](https://github.com/ShixiangWang))
- DAG 边推断展开 {config.x} 占位符（from_rules_with_config） ([@ShixiangWang](https://github.com/ShixiangWang))
- 将死锁/资源语义与钳制变更同步 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_31}

- **信息：** 在 info --json 中派生工作流 git 来源 (#124) ([@ShixiangWang](https://github.com/ShixiangWang))
- **运行日志：** 每次运行独立归档日志，带版本化页眉 + 报告 git sha ([@ShixiangWang](https://github.com/ShixiangWang))
- **来源记录：** 在检查点中记录工作流 git HEAD SHA (#115) ([@ShixiangWang](https://github.com/ShixiangWang))
- 部分模块运行（--module）+ git 固定版本的 include (#112 弹性设计) ([@ShixiangWang](https://github.com/ShixiangWang))
- **include：** 工作流模块的类型化接口契约 (#112 模块切片) ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 散播规则使用作业数组 (issue #74 phase 3) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Singularity 规范接受本地 SIF 路径（站点部署的镜像） ([@ShixiangWang](https://github.com/ShixiangWang))
- 工作流全局 shell 前导脚本 (issue #92) + 显式 null-stdin 契约 (issue #101) ([@ShixiangWang](https://github.com/ShixiangWang))
- 掩码敏感配置值 + 接入规则级 required=false (#99 B1/B2) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 感知交换空间的资源检测——上限为内存 + 交换空间 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 跨进程环境创建互斥锁——跨运行串行化 conda 创建 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** {effective_threads}/{effective_memory_mb} 占位符——工具按机器能力调整自身规格 ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群运行：** 报告快照对齐 + cluster.md 交叉引用（PR #93 后续） ([@ShixiangWang](https://github.com/ShixiangWang))
- 当 profile 声明 [cluster] 时，run --profile 提交给调度器 (issue #74 phase 2) ([@andrewbudge](https://github.com/andrewbudge))
- **核心：** [[references]] 条目可以声明环境 ([@ShixiangWang](https://github.com/ShixiangWang)) ([#90](https://github.com/Traitome/oxo-flow/pull/90))
- **命令行：** 在 --samples 下统一样本选择 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** info 从 [config] 注释派生配置描述 ([@ShixiangWang](https://github.com/ShixiangWang)) ([#86](https://github.com/Traitome/oxo-flow/pull/86))

### 维护 {#maintenance_21}

- **依赖：** h2 0.4→0.4.16，对 aws-sdk 的 h2 0.3 忽略 RUSTSEC-2026-0258 ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_5}

- **核心：** 测试辅助函数使用结构体初始化，而非 Default + 重新赋值 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 合并可折叠 if（变基后 clippy -D warnings 无告警） ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_9}

- **核心：** 测试生产环境锁路径派生逻辑 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 环境创建锁测试使用临时目录，而非真实 HOME ([@ShixiangWang](https://github.com/ShixiangWang))
- 断言 mamba 后端检测到的二进制 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.13.0] — 2026-08-15 {#0130-2026-08-15}

### 错误修复 {#bug-fixes_40}

- **核心：** Pixi 后端使用 --manifest-path（工作流规范指定文件） ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** LSF 依赖标志在 submit.sh 中使用双引号 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** Venv 初始化使用 POSIX 的 . 而非 bash source ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 容器后端绑定绝对宿主机路径 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 按实例展开规则日志字段通配符 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** E003 豁免 [[values]] 声明的参数通配符 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 将环境徽章颜色绑定到主题令牌并刷新 SPA 包 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** Profile 合并顺序 + 信息准确性 + 计划 JSON 输出接口 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 加固发布评审发现的 v0.13 功能 ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** 向发布页发布 rpm 和 AppImage；文档：补全发布资产文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_11}

- 在发布页发布使用稳定名称的 latest CLI tar 包 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_35}

- 将 info 和 {log} 文档与发布评审行为同步 ([@ShixiangWang](https://github.com/ShixiangWang))
- 发布评审文档和持续集成修复 ([@ShixiangWang](https://github.com/ShixiangWang))
- [[values]] 扇出、临时规则、引用模板、profile 覆盖、{log}、pairs_list、计划 JSON ([@ShixiangWang](https://github.com/ShixiangWang))
- 编辑器设置指南——在 VS Code 和其他编辑器中将 .oxoflow 文件作为 TOML ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_32}

- **核心：** 引用构建器模板 + 命名规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 规则级临时工作目录（scratch = true） ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** [[values]] 参数通配符 + 引用构建器接线 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 展开路径的 DAG 边推断 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 增加 `info` 命令，逐键派生配置 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 通过核心 merge_profile 路由 profile 合并 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 注入 config.pairs_list + profile 覆盖模式 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 未知 --flag 直接报错 + dry-run --json 计划导出 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** {log} 占位符、数组配置连接、bash 执行器 ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** 桌面安装包名称包含 -desktop- 中缀 ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_6}

- **Web：** 环境徽章颜色使用语义主题令牌 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_10}

- Gallery_07 按语义而非决胜顺序断言拓扑顺序 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.12.0] — 2026-08-15 {#0120-2026-08-15}

### 错误修复 {#bug-fixes_41}

- **Web：** 在独立 Web 二进制中规范化 base_path ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 始终在 <head> 开头注入 <base> ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** Pbsnodes 属性行泄漏为节点名称 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在 POST /api/users 入口验证用户名 ([@ShixiangWang](https://github.com/ShixiangWang))
- **报告：** 仪表盘绝不将实例数除以规则数 ([@ShixiangWang](https://github.com/ShixiangWang))
- 升级兼容性和挂载路径加固（评审后续） ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 每条终止路径都释放配额 + 每日重置 + 终止状态守护 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 集群驱动程序结算离开实时队列的作业 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 暂存的远程密钥不得逃逸暂存目录树 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 审计、AI 缓存、聊天工具、流水线读取中的租户隔离缺口 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 通过集群字段进行远程 SSH 命令注入 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 工作区路径中的用户名/路径穿越，ZIP 下载中的符号链接泄漏 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 调度器探测必须尊重退出状态，而非仅看进程是否成功启动 ([@ShixiangWang](https://github.com/ShixiangWang))
- **脚本：** deploy-smoke hpc 场景在访问 /api/hpc 前完成认证 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在 hpc.rs 中完整收集 LSF/SGE 状态 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 注释过时的脚手架模板占位符 + 同步 --strict 帮助文本 (#83) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** --acct 可选 JobID panic、数组任务批处理偏好、测试缺口 (#83 P1-13) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 恢复 --workdir 检查点优先级、模板自动转义 + 路径解析、json/md 门禁 (#83 P1-1/P0-9) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 不缓存共享运行时 AI 提供商回退——运行时提供商切换必须立即生效（chat_agent_integration 发现过期的缓存脚本化提供商） ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 如实记录每进程 CPU 文档 + 防不稳定断言 + SeqCst (#83 P1-13) ([@ShixiangWang](https://github.com/ShixiangWang))
- **报告：** 提交实际的 report_metrics 拆分——孤立 adapters.rs 现已被编译 (#83 P1-5) ([@ShixiangWang](https://github.com/ShixiangWang))
- **报告：** 样本矩阵引擎真实实例命名、过滤路径 panic 守护、STAR 百分比解析 (#83 P1-5) ([@ShixiangWang](https://github.com/ShixiangWang))
- 集群提交展开通配符、捕获真实作业 ID、显示 walltime (#74 阶段 1) (#84) ([@andrewbudge](https://github.com/andrewbudge)) ([#84](https://github.com/Traitome/oxo-flow/pull/84))
- **持续集成：** 让端到端测试套件真正通过——速率限制逃生口、访客导航、画布模式固定 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 仪表盘运行列表信封适配 + fmt 规范化；文档：README DAG 技术栈（React Flow + d3-dag，而非 cytoscape） ([@ShixiangWang](https://github.com/ShixiangWang))
- **部署冒烟：** 面向已部署服务器的二进制发现；限定范围清理 ([@ShixiangWang](https://github.com/ShixiangWang))
- 运行列表——可点击行、详情滚动到视野内、分页 (issue #79 P2) ([@ShixiangWang](https://github.com/ShixiangWang))
- 消除 CSP unsafe-eval 违规——报告图表使用 vega-interpreter (issue #79 P2) ([@ShixiangWang](https://github.com/ShixiangWang))
- **存储：** 使 s3-storage 可编译——head() NotFound 返回 None、同步客户端初始化、删除无效 match 分支 (#80) ([@ShixiangWang](https://github.com/ShixiangWang))
- Storage_resolver 仅本地可用（cfg 分支随功能 opt-in 一起落地）；snapshot 四参数调用 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **示例库：** 在 16S QIIME2 模板中声明可选分类器配置 (#79 E005) ([@ShixiangWang](https://github.com/ShixiangWang))
- /api/health 报告真实部署模式 (issue #79 P1-03 系列) ([@ShixiangWang](https://github.com/ShixiangWang))
- 状态单一来源、界面接线、AI 交付、编辑器守护 (issue #79 R-02/03/04/06/07/09/10) ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 平台安全三要素——速率限制、审计追踪、管理员认证 (issue #79 P1-04/05/06) ([@ShixiangWang](https://github.com/ShixiangWang))
- 一次运行对应一个进程组；如实表达崩溃恢复 (issue #79 P1-01/P1-02) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 对瞬时磁盘 I/O 错误重试 SQLite 连接池初始化（持续集成运行器不稳定） ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 用 crypto.randomUUID 替换 Date.now；在 showToast 导出上抑制快速刷新警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 单一有序聊天事件通道——不在 yield 中选择、结果装箱 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 按 Anthropic 配对规则合并每轮 tool_result 块——第二项实时发现 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** Claude 后端发出 tool_use 块——由实时往返测试发现 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 启动时恢复数据库持久化的 AI 配置；chat_messages 表 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 回退旧版处理器本地边类型上的 kind 字段 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 将流水线所有权归属于操作用户；计算真实有效的 AI 配置 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在服务端验证并消费 OAuth state ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 统一各初始化路径的 audit_logs 模式；insert_run 填充所有列 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 将运行状态词汇统一为 completed ([@ShixiangWang](https://github.com/ShixiangWang))
- 从 crate 本地 templates/ 嵌入模板示例库，使 cargo publish 正常工作 (issue #76 P1-3 后续) ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_12}

- 删除端到端作业中失效的 PATH 覆盖步骤（Actions 中 env 上下文 PATH 为空） ([@ShixiangWang](https://github.com/ShixiangWang))
- 前端构建 + 端到端作业门禁 Web 界面 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_36}

- Webhook 签名方案、审计仅管理员范围、重试/暂停终止守护 ([@ShixiangWang](https://github.com/ShixiangWang))
- 生产部署——systemd 单元 + nginx 反向代理 ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除功能介绍中过时的 v0.10.x 版本前缀 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修正 ACMG Tier III“意义未明”措辞 (#83) ([@ShixiangWang](https://github.com/ShixiangWang))
- 报告能力——指标解析、模板接线、自动快照 (#83 任务 5) ([@ShixiangWang](https://github.com/ShixiangWang))
- API 参考指向代码生成的规范；删除过时的手工维护 openapi.yaml ([@ShixiangWang](https://github.com/ShixiangWang))
- 每用户 AI 凭据解析 + 画布注释保留 ([@ShixiangWang](https://github.com/ShixiangWang))
- 部署模式——OXO_FLOW_DISABLE_RATE_LIMIT 测试逃生口 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 README 和指南导航中链接 oxo-flow-community 目录 ([@ShixiangWang](https://github.com/ShixiangWang))
- 桌面应用——SPA 资产随 static/ 预构建发布（需重建以获得最新界面） ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除关于 oxo-flow 本身的剩余临床级声明 (#83 P0-1) ([@ShixiangWang](https://github.com/ShixiangWang))
- 报告文档全面梳理——如实声明、新标志、新章节 (#83) ([@ShixiangWang](https://github.com/ShixiangWang))
- 协作——共享落地页、强制可见性、版本历史 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 Web 文档与 v0.11 加固同步（文件/实例/webhook/API 密钥/重试语义/共享落地页/远程集群执行/多租户/引导模式） ([@ShixiangWang](https://github.com/ShixiangWang))
- 桌面安装包发布资产表（dmg/deb/rpm/AppImage） ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run 用法/对齐说明 + 带峰值 RSS 列的状态时序示例 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将命令页面与对齐审计及新 ai 命令页面同步 (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- 中国网络镜像参考——快照发现、推荐技术栈、可重跑探测脚本 (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 #80 + #67 同步暂存/pairs 重入/HMAC/集群日志/诊断 ([@ShixiangWang](https://github.com/ShixiangWang))
- #80 后续设计——S3 工具链升级、远程暂存、pairs 重入 (#80) ([@ShixiangWang](https://github.com/ShixiangWang))
- 执行后端、存储失效、检查点重入 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- 部署模式反映已验证行为（子路径挂载、运行控制实况、用户/审计管理） ([@ShixiangWang](https://github.com/ShixiangWang))
- issue #78 实施计划——横跨 P1/P2/P3 的 19 项任务 ([@ShixiangWang](https://github.com/ShixiangWang))
- 刷新过时测试计数；澄清对齐契约注释 ([@ShixiangWang](https://github.com/ShixiangWang))
- issue #78 设计规范——静态计划 + 可插拔执行器（P1/P2/P3） ([@ShixiangWang](https://github.com/ShixiangWang))
- 在检查点格式中记录墓碑状态（status + 术语表） ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除 Web 评估报告——已被 issue #79 取代 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 run/dry-run/故障排除中同步一致性工作 ([@ShixiangWang](https://github.com/ShixiangWang))
- 增加 Web 模拟用户评估报告（12 种用户画像、五维判定） ([@ShixiangWang](https://github.com/ShixiangWang))
- 增加 Web 模拟用户评估设计 ([@ShixiangWang](https://github.com/ShixiangWang))
- 标记 Web 设计规范完成——已合并到 main ([@ShixiangWang](https://github.com/ShixiangWang))
- 全部阶段完成——规范状态最终确定 ([@ShixiangWang](https://github.com/ShixiangWang))
- 实时 AI 验证完成——真实 Claude 循环已端到端验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 规范中的最终阶段状态注解 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 Web 规范中注解 P2/P3 完成情况与偏差 ([@ShixiangWang](https://github.com/ShixiangWang))
- P3 AI 助手实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- DAG 编辑 API 扩展操作 + Web 画布操作指南 ([@ShixiangWang](https://github.com/ShixiangWang))
- P2 图形编辑器实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 Web 设计规范中注解 P0 修复 ([@ShixiangWang](https://github.com/ShixiangWang))
- P0 执行实况实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 全生命周期设计规范——图形编辑器、有依据的 AI、执行实况修复 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_33}

- **Web：** 规则时间线——终端原生的标志性元素 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 配额端点报告操作用户的用量 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 运行自动快照 + --r-data TSV 导出 + report --diff/--acct (#83 P1-14/P1-15/P1-6/P1-13) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 无参数 report 发现运行、--run/--failed/--plan、模板接线 (#83 P1-1/P0-9/P2-7) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 通过 utoipa 生成代码级 OpenAPI 3.1 规范 (issue #82 P1-13) ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 采样 CPU 秒计量 → BenchmarkRecord + 如实呈现 CPU 列 (#83 P1-13) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 画布编辑中保留 TOML 注释/格式 (issue #82 P2-3) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 每用户 AI 提供商运行时隔离（延期 #82 项） ([@ShixiangWang](https://github.com/ShixiangWang))
- **报告：** fastp/flagstat/STAR/featureCounts/bcftools/kraken2 指标适配器 + 规则×样本矩阵 (#83 P1-5) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 通过 SSH 执行远程集群任务——暂存/启动/轮询/拉取 (#82 部署模式) ([@ShixiangWang](https://github.com/ShixiangWang))
- **报告：** 执行实况报告——WS1 如实表达 + WS2 检查点事实 + WS3 单一契约 (#83) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** #81 待办——验证对齐、CLI 命令暴露、杂项修复 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 打磨——深色模式、TOML 高亮、配额强制执行、错误行跳转 (#82 P1-9/P2) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** API 契约与清理——diff 契约、分页、webhook、API 密钥、规则级 SSE (#82 P1-3/P1-4/P1-10/P1-12/P1-13/P1-18) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 新手层——引导式构建器、面向任务的主页、i18n zh、按角色裁剪导航 (#82 P1-5/P1-7/P1-8/P1-15) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 共享闭环 + 流水线版本历史 (#82 P0-6/P1-14) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 运行循环闭环——真实重试、日志视图、实例、取消、遥测 (#82 P0-3/P0-7/P1-1/P1-2/P1-19) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 文件服务层——下载/预览/压缩结果、分片上传 (#82 P0-1/P0-2) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 多租户隔离——每个运行/流水线/控制端点的所有权作用域 (#82 P0-4/P0-5) ([@ShixiangWang](https://github.com/ShixiangWang))
- **持续集成：** GitHub 发布附带桌面安装包——macOS .app/.dmg、Linux .deb/.rpm/.AppImage ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 对齐审计——status --timing 内存列、touch --workdir + 工作流目录基准、测试执行标志、resume -k/--timeout、batch --json 生效、-d 短选项统一 (#67 后续) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** dry-run 与 run 对齐——--arg/KEY=VALUE/--sample/--rerun/--resume-failed、共享覆盖辅助函数、预览中的执行器新鲜度门禁（4 个新对齐场景） ([@ShixiangWang](https://github.com/ShixiangWang))
- 部署冒烟测试套件（7 个场景）+ CLI serve 的配置文件默认值 ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 界面中的实例级 dry-run 预览 (issue #79 P2) ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 采样峰值 RSS 计量 → BenchmarkRecord + 诊断 resource_bottlenecks，阈值为声明上限的 ≥80% (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 集群日志——通过 ExecutorBackend::logs 解析最后一个存根（sacct/qstat/qacct/bacct），已用模拟调度器测试 (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Webhook：** 真实 HMAC-SHA256 签名（已通过 RFC 4231 验证），旧版 keyed-sha256 位于 signature_scheme 之后 (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- **重入：** [[pairs]] 驱动的检查点重入——清单对、pair_id 标识、E015 冲突、E016 碰撞、E014 扩展 (#80) ([@ShixiangWang](https://github.com/ShixiangWang))
- **存储：** 远程暂存/上传——以 etag 为键的缓存、规则副本上的模式替换、验证后上传、MinIO 端到端测试 (#80) ([@ShixiangWang](https://github.com/ShixiangWang))
- **存储：** S3 存储可编译并实际工作——环境配置、path-style opt-in、解析器注册、MinIO etag 端到端测试 (#80) ([@ShixiangWang](https://github.com/ShixiangWang))
- **界面：** 设计系统 v2——终端语言视觉标识 (issue #79 美学) ([@ShixiangWang](https://github.com/ShixiangWang))
- 平台配置文件 + SSH 集群连接（Web）——ai/ssh 定制接口 ([@ShixiangWang](https://github.com/ShixiangWang))
- 桌面打包——通过 cargo-bundle 生成单文件 .app/.dmg/.deb；serve 环境变量 + --open ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** dry-run 预览确定性的重入重建 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 运行循环中的检查点重入钩子 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 检查点重入——清单接口、模板重新展开、记录 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 将 StorageResolver 传入清单快照；远程输入不可用时优雅降级 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 感知 Etag 的远程清单快照 + 统一 manifests_match (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 远程清单条目（scheme/key/etag/size），向后兼容 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** StorageBackend::head + RemoteStat——S3 ETag / GCS md5Hash (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- 16S 扩增子示例库模板（QIIME2 主干）——issue #79 R-10 领域缺口 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** BackendDriver——带队列上限和失败传播的提交/轮询循环 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- 子路径部署——--base-path 真正挂载应用 (issue #79 部署模式) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** ExecutorBackend trait + ClusterExecutor，共享作业 ID/状态解析 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** ScheduledPlan + ScheduledRule——与执行器无关的静态计划 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- 带墓碑状态的临时规则 + 惰性级联向上；可配置缓存老化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 弥合 dry-run/run 一致性缺口 + 内容哈希失效 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 运行诊断聊天工具；工具错误发出 ToolResult 事件 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 我的流水线页面（打开/导出/删除）、流水线加载、登录页面 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 聊天提示强制 TOML 数组 I/O，并直接验证修复；6 轮 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 报告问答与可视化回答真实运行数据 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 运行选项对话框——样本、目标、keep-going、最大作业数；模板加载 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 聊天渲染有依据的工具调用卡片 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 聊天运行有依据的智能体循环，并产生真实流式事件 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 编排器事件接收器和取消 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 面向兼容 OpenAI 的提供商的流式聊天 ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** React Flow 画布编辑器——面板、检查器、边类型、监控复用；移除 cytoscape ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** dag 编辑 API 中空 patch 键删除字段 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** DAG 节点携带环境和完整序列化规则 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 面向编辑器面板的知识搜索端点 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** DAG 边标记为文件边或声明边 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** DAG 编辑 API 通过 TOML-patch update_rule 支持完整规则规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 节点状态从引擎检查点派生；删除失效的 run_nodes 表 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 取消/暂停/恢复向实时运行进程组发送信号 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 执行器注册运行进程组，并服从取消状态 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 用于真实运行控制的进程组注册表 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_22}

- rust-toolchain 1.92.0 → 1.97.1（aws-sdk MSRV 1.94.1；#80） ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** lint 零错误；lint 加入持续集成前端门禁 ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_9}

- **命令行：** 将 report 命令参数归入 ReportArgs（clippy too_many_arguments，-D warnings） ([@ShixiangWang](https://github.com/ShixiangWang))
- 使聊天降级缓冲区通过 clippy，并整理审计模块布局 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 集群提交通过 ExecutorBackend 渲染；P1 验收测试 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 删除旧版处理器、旧版路由器，以及 20 用户模拟测试（5 千多行） ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 删除旧版处理器模块和 20 用户模拟测试；hpc_status 移至 observability ([@ShixiangWang](https://github.com/ShixiangWang))
- **前端：** 删除失效的 Runs 页面和 SSEClient；修复新组件 lint ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_7}

- **Web：** 为运行中的徽章增加留白 + Share 中最后一个硬编码颜色 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 用主题令牌替换硬编码十六进制颜色 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** Rustfmt hpc.rs 探测条件（持续集成 fmt 门禁） ([@ShixiangWang](https://github.com/ShixiangWang))
- 为每用户 AI 行使用类型别名（clippy complex-type） ([@ShixiangWang](https://github.com/ShixiangWang))
- 为每用户 AI 行使用类型别名（clippy complex-type） ([@ShixiangWang](https://github.com/ShixiangWang))
- Clippy——clamp、let-chains、vec 字面量、类型别名、Option::map（工作区干净，除 #83 进行中外） ([@ShixiangWang](https://github.com/ShixiangWang))
- Cargo fmt 规范化（配置加载器、预览处理器、dry-run 测试） ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 合并预览提取中的嵌套 if（clippy -D warnings）；文档：remote-glob 措辞 (#67) ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除审计测试模块移动留下的空行 ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 删除重复的测试导入 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 删除字符串上多余的 into ([@ShixiangWang](https://github.com/ShixiangWang))
- **AI：** 合并流式用量捕获中的嵌套 if ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_11}

- 为丰富的 validate 信封更新构造器；hpc 模式路由现在要求认证 (#82 P0-5) ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在路由器测试中初始化两层数据库（#79 审计中间件通过旧版连接池插入） ([@ShixiangWang](https://github.com/ShixiangWang))
- BackendDriver 检查点重入——通过模拟调度器进行第二轮执行 (#78) ([@ShixiangWang](https://github.com/ShixiangWang))
- 为集群持续集成提供模拟 SLURM 调度器夹具 (issue #78/#74) ([@ShixiangWang](https://github.com/ShixiangWang))
- 对齐契约矩阵守护 run/dry-run 一致性 (issue #77) ([@ShixiangWang](https://github.com/ShixiangWang))
- 在恢复测试中 upsert AI 配置行（可并行） ([@ShixiangWang](https://github.com/ShixiangWang))
- 将脚本化提供商聊天场景合并为一个顺序测试（注册表是进程级的） ([@ShixiangWang](https://github.com/ShixiangWang))
- 脚本化提供商聊天测试使用支持异步的锁 ([@ShixiangWang](https://github.com/ShixiangWang))
- 旧版测试规范中的流水线页面标题 ([@ShixiangWang](https://github.com/ShixiangWang))
- OAuth state 测试自行初始化基础设施连接池（此前依赖顺序） ([@ShixiangWang](https://github.com/ShixiangWang))
- 根 Web 集成测试预期 completed 状态词汇 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.11.0] — 2026-08-13 {#0110-2026-08-13}

### 错误修复 {#bug-fixes_42}

- 从 crate 本地 templates/ 嵌入模板示例库，使 cargo publish 正常工作 (issue #76 P1-3 后续) ([@ShixiangWang](https://github.com/ShixiangWang))
- 示例库示例的科学评审——RG 转义、环境不匹配 ([@ShixiangWang](https://github.com/ShixiangWang))
- 顶层示例的科学评审——read group、DAG 竞态、环境不匹配 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将模板示例库嵌入二进制——模板可从已安装发布版工作 (issue #76) ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 运行标志传递到 CLI 执行器——issue #69 后续 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 提供商健壮性——工具调用修复、溢出恢复、结果有界 (issue #73，阶段 1 + 2.4) ([@ShixiangWang](https://github.com/ShixiangWang))
- 检查点复用验证输入清单——issue #72 ([@ShixiangWang](https://github.com/ShixiangWang))
- 深度检查尊重 --workdir；删除重复的 #70 锁测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 dry_run_command 上允许 too_many_arguments（clippy -D warnings） ([@ShixiangWang](https://github.com/ShixiangWang))
- 就绪路径相对于工作流目录解析，而非进程当前目录 (issue #63) ([@ShixiangWang](https://github.com/ShixiangWang))
- 对尾部覆盖项吞掉运行标志的情况给出可操作的错误 (issue #71) ([@ShixiangWang](https://github.com/ShixiangWang))
- MCP 工具桥以 def 名称注册 (issue #61) ([@ShixiangWang](https://github.com/ShixiangWang))
- 非 UTF-8 CLI 参数不再导致 panic ([@ShixiangWang](https://github.com/ShixiangWang))
- #59 合并后评审——包清单来源、临时目录清理、如实测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 包门禁探测 stdin，并在持续集成中对测试代码运行 lint ([@andrewbudge](https://github.com/andrewbudge))
- 将模块反序列化代码移到测试模块之前（test 模块之后仍有条目的 lint） ([@ShixiangWang](https://github.com/ShixiangWang))
- 示例——GATK 最佳实践比对标志和 BQSR 已知位点 ([@ShixiangWang](https://github.com/ShixiangWang))
- Web——运行持久化、按 ID 导出、SSE 完成、旧版数据库迁移 ([@ShixiangWang](https://github.com/ShixiangWang))
- 命令行——JSON 输出、帮助文本、report --ai 回退、pixi 环境创建 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 知识——图完整性测试、悬空边、如实计数 ([@ShixiangWang](https://github.com/ShixiangWang))
- 引擎——资源组快速失败、延迟分块清理、配置变量展开 ([@ShixiangWang](https://github.com/ShixiangWang))
- Transform 运算符——分块扩展、GatherVcfs 参数、清理实现 ([@ShixiangWang](https://github.com/ShixiangWang))
- 示例和工作流格式文档的科学正确性 ([@ShixiangWang](https://github.com/ShixiangWang))
- 示例库示例——多组学与 scRNA-seq 的样本扩展和输出路径 ([@ShixiangWang](https://github.com/ShixiangWang))
- resolve_config_list 拆分逗号连接字符串；samples_list 可用于 expand_inputs ([@ShixiangWang](https://github.com/ShixiangWang))
- RNA-seq 示例库——multiqc 不得依赖 index_bam ([@ShixiangWang](https://github.com/ShixiangWang))
- diff 现在检测默认值、pairs 和样本组变更 ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run -j 建议受 DAG 宽度限制——提供专业并行度建议 ([@ShixiangWang](https://github.com/ShixiangWang))
- 资源池等待可用资源而非失败；提供专业 -j 建议 ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run 按并行组顺序列出规则，而非任意拓扑顺序 ([@ShixiangWang](https://github.com/ShixiangWang))
- apply_defaults 必须尊重规则级 resources.threads/memory ([@ShixiangWang](https://github.com/ShixiangWang))
- 对图树视图中的下游规则去重 ([@ShixiangWang](https://github.com/ShixiangWang))

### 持续集成/持续交付 {#cicd_13}

- 重新打标签时容忍已同步版本（sync-version 幂等性） ([@ShixiangWang](https://github.com/ShixiangWang))
- 将发布目标安装到固定工具链（macOS 构建） ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_37}

- v0.11.0 更新日志——仓库工作流、感知检查点的 dry-run、AI 解释/健壮性、命令整合 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 README、CONTRIBUTING、AGENTS 的子命令数量更新为 29 (issue #76 后续) ([@ShixiangWang](https://github.com/ShixiangWang))
- 为命令整合更新指南——状态时序视图、导出 compose、已移除命令、profile 机制 (issue #76) ([@ShixiangWang](https://github.com/ShixiangWang))
- 统一示例库嵌入方式，并发布所引用的环境规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- 从运行试点流程和 DAG 跳过清单交叉链接 dry-run 检查点预览 (issue #66 后续) ([@ShixiangWang](https://github.com/ShixiangWang))
- 将规则钩子和 optional 标记为已解析但未强制执行 (issue #75) ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 动作空间变更后修正 'ai status' 引用 (issue #65) ([@ShixiangWang](https://github.com/ShixiangWang))
- ai explain + 提供商健壮性参考 (issues #65, #73) ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 #72 输入清单失效同步到故障排除、DAG 跳过指南和术语表 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 validate/env 交叉链接到 test --deep（D002/D003 覆盖环境文件和 PATH 二进制，issue #64 后续） ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成 #68/#70 文档梳理——validate 路径基准、clean 锁守护、run --workdir 场景 ([@ShixiangWang](https://github.com/ShixiangWang))
- 补全每个命令、子命令和参数的帮助描述 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 #63 就绪检查 + --samples ready 同步到 run/dry-run/test/队列操作指南 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将示例库概念解释链接到参考文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 WGS 示例库中解释 expand_inputs 并附参考链接 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将配置变更失效同步到 run/resume/status/architecture/workflow-format ([@ShixiangWang](https://github.com/ShixiangWang))
- 向初学者讲解通配符的扇出与扇入 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 #60 试点工作流同步到快速开始、队列操作指南和 wgs 示例库 ([@ShixiangWang](https://github.com/ShixiangWang))
- API 密钥使用 sk-<YOUR-KEY> 占位符形式（不使用裸 sk-... 模式） ([@ShixiangWang](https://github.com/ShixiangWang))
- run --bundle 门禁语义——非交互会话和 --json 要求 --yes；修复 --profile 行 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面审计——将全部页面与引擎行为和科学规范同步 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将示例库页面与示例中的科学修复同步 ([@ShixiangWang](https://github.com/ShixiangWang))
- 操作指南审计——使 12 份指南与引擎行为一致；修复示例资源 ([@ShixiangWang](https://github.com/ShixiangWang))
- 示例库索引——澄清 graph（模板）与 dry-run（展开后）的 DAG 区别 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解释 {input} 与 {input[0]} 的等价性及各自适用场景 ([@ShixiangWang](https://github.com/ShixiangWang))
- 澄清 gather 路由通过 scatter.gather 声明，而非推断 ([@ShixiangWang](https://github.com/ShixiangWang))
- 记录复杂 scatter-gather 中的 gather 推断可靠性 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修正多组学 -j 建议——资源池按线程容量调度 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 -j 取值与专业建议统一；澄清可选输入/输出 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 create_context 中注明 ToolRegistry 不可 Clone 的限制 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 ai-cli.md 中记录四个嵌入式 AI 知识来源 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 AI CLI 命令参考中记录 env create --ai ([@ShixiangWang](https://github.com/ShixiangWang))
- 环境管理——补充缺失的 mamba 和 modules 章节 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用专业的配对肿瘤/正常设计重写变异检测教程 ([@ShixiangWang](https://github.com/ShixiangWang))
- 快速开始——输出目录自动创建，移除 mkdir 样板代码 ([@ShixiangWang](https://github.com/ShixiangWang))
- 从快速开始运行输出中移除过时的 INFO 日志行 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将自定义脚本示例扩展为两个链式脚本规则 ([@ShixiangWang](https://github.com/ShixiangWang))
- 重写自定义脚本教程，提供可运行示例和参数解释 ([@ShixiangWang](https://github.com/ShixiangWang))
- Multiqc 仅聚合两轮 QC；澄清并行调度 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复教程 DAG——使用目录输入时 multiqc 没有真实依赖 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将通配符模式提示移出 TOML 代码块 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复快速开始 Web 界面章节的 Markdown 列表渲染 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_34}

- 仓库工作流——直接拉取/运行 git 仓库克隆（无需包） ([@ShixiangWang](https://github.com/ShixiangWang))
- 整合命令——status 吸收 history，export 增加 compose，移除 history/package/profile/watch (issue #76) ([@ShixiangWang](https://github.com/ShixiangWang))
- 死代码审计的价值恢复——可选规则、钩子 ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run 检查点预览——重跑影响范围与保护范围 (issue #66) ([@ShixiangWang](https://github.com/ShixiangWang))
- Web 运行链接到持久工作目录的已保存流水线——issue #69 ([@ShixiangWang](https://github.com/ShixiangWang))
- ai explain——三层工作流解释 (issue #65) ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run/test/clean/report/resume 支持 --workdir；validate 使用工作流目录 (issue #68) ([@ShixiangWang](https://github.com/ShixiangWang))
- 工作目录锁防止并发运行的检查点竞态 (issue #70) ([@ShixiangWang](https://github.com/ShixiangWang))
- test --deep 流水线健康检查 (issue #64) ([@ShixiangWang](https://github.com/ShixiangWang))
- 检查点记住其工作目录；resume 从该目录重新运行 (issue #68) ([@ShixiangWang](https://github.com/ShixiangWang))
- 样本就绪检查 + --samples ready，支持增量数据到达 (issue #63) ([@ShixiangWang](https://github.com/ShixiangWang))
- 配置变更影响分析——精确使检查点失效 (issue #62) ([@ShixiangWang](https://github.com/ShixiangWang))
- 自定义技能阶段 2（MCP 工具技能）+ 阶段 3（SKILL.md）——issue #61 ([@ShixiangWang](https://github.com/ShixiangWang))
- 运行日志横幅页眉；修复帮助文本艺术字形 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用户定义的自定义技能——阶段 1 安全最小循环 (issue #61) ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 预检与试点总结 (issue #60 阶段 2)——科学约束 + 规模扩展预测 ([@ShixiangWang](https://github.com/ShixiangWang))
- 试点子集（--samples）和强制重跑（--rerun），用于快速失败探索 ([@ShixiangWang](https://github.com/ShixiangWang))
- graph --expanded 显示运行时 DAG；简化 wgs-germline 配置 ([@ShixiangWang](https://github.com/ShixiangWang))
- report --ai 增加通俗语言结果解读 ([@ShixiangWang](https://github.com/ShixiangWang))
- env create --ai 支持 pixi 后端；ToolRegistry 可共享 ([@ShixiangWang](https://github.com/ShixiangWang))
- 嵌入流水线知识图（78 个技能、470 条转换）+ 令牌成本优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 嵌入 562 个 bioSkills Agent Skills + lookup_skill AI 工具 ([@ShixiangWang](https://github.com/ShixiangWang))
- 嵌入完整 Bioconda CLI 数据库（6103 个工具）供 AI 工具查找 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为全部 CLI 参数和选项增加帮助文本 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 驱动的环境规范生成（env create --ai） ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_10}

- 合并 PR #59：修复包确认门禁，并在持续集成中对测试代码运行 lint ([@ShixiangWang](https://github.com/ShixiangWang)) ([#59](https://github.com/Traitome/oxo-flow/pull/59))

### 重构 {#refactoring_10}

- 示例库文档通过片段 include 嵌入；CLI 嵌入全部 15 个模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- 单层示例——顶层工作流并入示例库（11–15） ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除工作区中 74 个死代码项——逐符号审计 ([@ShixiangWang](https://github.com/ShixiangWang))
- 截断配置变更摘要中的指纹不匹配列表 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成 issue #61 评审清理 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将系统资源日志从 INFO 改为 DEBUG，内存以 GB 显示 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_12}

- 深度验证嵌入式知识来源 + 修复 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.10.2] — 2026-08-12 {#0102-2026-08-12}

### 错误修复 {#bug-fixes_43}

- 使用基于宏的归档构建，实现与格式无关的发布 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在清单中预留签名，加固包解压路径 ([@andrewbudge](https://github.com/andrewbudge))
- 解决 clippy lint（collapsible_if、needless_borrow、未使用变量） ([@ShixiangWang](https://github.com/ShixiangWang))
- 修正贡献者章节中 Andrew Budge 的 GitHub 用户名 ([@ShixiangWang](https://github.com/ShixiangWang))
- Wgs_germline combine_gvcfs 样本扩展 ([@ShixiangWang](https://github.com/ShixiangWang))
- 现代化示例并同步示例库文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复损坏的 transform 分块路径和 wgs_germline 样本来源 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_38}

- 在 publish.md 和 run.md 中增加 --format、--bundle、--yes ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 report.md 和 workflow-format.md 中记录可插拔报告章节系统 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面审计并修复全部文档（83 个问题） ([@ShixiangWang](https://github.com/ShixiangWang))
- 现代化主页示例并修正能力声明 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 README 中增加贡献者章节，使用 GitHub 风格头像展示 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_35}

- 归档格式抽象（.tar.gz + .tar.zst）、拉取文档、确认门禁 ([@ShixiangWang](https://github.com/ShixiangWang))
- 增加带 --yes 标志的包执行确认门禁 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在包清单中增加逐规则资源摘要 ([@ShixiangWang](https://github.com/ShixiangWang))
- 可插拔报告章节系统，支持领域自动检测 ([@ShixiangWang](https://github.com/ShixiangWang))
- Compose 支持、conda 包版本说明符、临床合规报告 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.10.1] — 2026-08-11 {#0101-2026-08-11}

### 错误修复 {#bug-fixes_44}

- 集群分区渲染、AI crate 中的 forbid(unsafe)、环境检测 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 分析精度、调试展开、keep_going 传播 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI Companion 提示语法、令牌跟踪、设置用户体验 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_39}

- 在快速开始和部署章节中澄清 Web 界面入口 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将三模式部署移到 Web API 章节之后 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为第 10 个工作流增加 transform-operator 示例库页面 ([@ShixiangWang](https://github.com/ShixiangWang))
- 简化 README，修正全部文档中的过时事实 ([@ShixiangWang](https://github.com/ShixiangWang))
- 系统检查并优化 README.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面革新 DAG 执行文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_36}

- PDF 报告支持、秘密扫描、Vega-Lite 仪表盘、安全文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_5}

- 事件驱动的细粒度调度器取代分组屏障 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.10.0] — 2026-08-10 {#0100-2026-08-10}

### 错误修复 {#bug-fixes_45}

- validate_command 改为异步，防止嵌套运行时崩溃 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_40}

- 在命令参考中增加 ai test/setup 子命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 oxo-flow-ai crate 更新全部项目文档和持续集成 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成设计规范——所有阶段均已验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完整 AI CLI 命令参考 + 端到端验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用简化阶段更新设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完成设计规范——全部 5 个阶段完成 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为阶段 1–3 更新 AI CLI 指南和设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- 用阶段 2 实施日志更新设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 原生 CLI 综合设计文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_37}

- oxo-flow ai test + ai setup + ai status 子命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 验证 DeepSeek 的两种 API 格式并更新文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- AiRuntime 作为 template 命令的单一入口接入 ([@ShixiangWang](https://github.com/ShixiangWang))
- L3 智能体 + 作用域配置 + 技能发现接入命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 会话跟踪 + ai status 命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 从工作流 [ai] 章节自动检测 AI ([@ShixiangWang](https://github.com/ShixiangWang))
- 专业 AI 提示 + debug --ai + lint --ai ([@ShixiangWang](https://github.com/ShixiangWang))
- 阶段 5——MCP 桥 + 技能系统 ([@ShixiangWang](https://github.com/ShixiangWang))
- 阶段 4——作用域级 AI 配置 + AI 插件系统 ([@ShixiangWang](https://github.com/ShixiangWang))
- 阶段 3——运行失败时的 AI 错误恢复 ([@ShixiangWang](https://github.com/ShixiangWang))
- 阶段 2——AI 驱动的 dry-run 和 validate 分析 ([@ShixiangWang](https://github.com/ShixiangWang))
- Web crate 迁移 + AI CLI 文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 阶段 1——oxo-flow-ai crate + AI 驱动的模板生成 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_23}

- 修复持续集成审计步骤，增加 --no-fetch 回退 ([@ShixiangWang](https://github.com/ShixiangWang))
- Cargo update——兼容语义化版本的依赖升级 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.9.4] — 2026-08-09 {#094-2026-08-09}

### 功能 {#features_38}

- 类型化配置值 + 完整 ConfigDef 运行时强制执行 ([@ShixiangWang](https://github.com/ShixiangWang))
- 强制执行 ConfigDef choices 验证 + 敏感信息掩码 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.9.3] — 2026-08-09 {#093-2026-08-09}

### 错误修复 {#bug-fixes_46}

- 支持 when 条件中的 arguments.* 引用 ([@ShixiangWang](https://github.com/ShixiangWang))
- 传递规则失败状态，跳过一次计数 ([@andrewbudge](https://github.com/andrewbudge))
- 传递规则失败状态，跳过一次计数 ([@andrewbudge](https://github.com/andrewbudge))
- 清理执行和工作流处理器中剩余的错误信息泄漏 ([@ShixiangWang](https://github.com/ShixiangWang))
- 清理错误消息、动态分享 URL、部署测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 认证会话持久化与外键约束 ([@ShixiangWang](https://github.com/ShixiangWang))
- API 成熟度、无障碍和跨页面状态持久化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 安全加固和 Web 界面生产就绪 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_39}

- PostgreSQL 后端激活 + 重新生成 OpenAPI 3.1 规范 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_24}

- [arguments]→[config] 合并的 fmt + clippy 合规 ([@ShixiangWang](https://github.com/ShixiangWang))
- 仓库清理——fmt、端口一致性、过时文件 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_11}

- PR #56——修复传递性失败传播和跳过计数 ([@ShixiangWang](https://github.com/ShixiangWang)) ([#56](https://github.com/Traitome/oxo-flow/pull/56))
- PR #56——修复传递性失败传播和跳过计数 ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_11}

- 完成 [arguments]→[config] 合并——测试、CLI 标志、格式 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 [arguments] 合并到升级后的 [config] 块 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_13}

- 全面浏览器界面 + 真实场景测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 多用户生命周期 Playwright 测试 + PostgreSQL 后端 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.9.2] — 2026-08-08 {#092-2026-08-08}

### 错误修复 {#bug-fixes_47}

- 在 CLI 随附 schema 中增加 references 属性 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_41}

- 全面记录样本/配对发现 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_40}

- 为仅肿瘤 CNV 和未配对场景提供可选配对控制 ([@ShixiangWang](https://github.com/ShixiangWang))
- 通过 --sample 标志全面支持样本/配对发现 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面自动构建索引，支持 9 种类型 + samples_list ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 [[references]] 与 Reference Discovery API 集成 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在引擎中增加 [[references]] 自动索引构建 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.9.1] — 2026-08-07 {#091-2026-08-07}

### 文档 {#documentation_42}

- 为 #50（工作流参数）和 #51（发布）更新全部文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_41}

- 增加 [arguments] 块和 --arg CLI 标志，用于工作流参数 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.9.0] — 2026-08-07 {#090-2026-08-07}

### 错误修复 {#bug-fixes_48}

- 并行执行中尊重 --target，清理警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 删除 format! 参数中冗余的引用 (#54) ([@Copilot](https://github.com/Copilot)) ([#54](https://github.com/Traitome/oxo-flow/pull/54))
- 删除 ai_provider Authorization 头中冗余的借用 (#53) ([@andrewbudge](https://github.com/andrewbudge)) ([#53](https://github.com/Traitome/oxo-flow/pull/53))
- publish 现在扫描 [rules.environment] 中的环境文件 (#52) ([@andrewbudge](https://github.com/andrewbudge)) ([#52](https://github.com/Traitome/oxo-flow/pull/52))
- 规则超过 --max-memory/--max-threads 上限时快速失败 (#49) ([@andrewbudge](https://github.com/andrewbudge)) ([#49](https://github.com/Traitome/oxo-flow/pull/49))
- 使 'run' 在非 TTY 和 --keep-going 下如实输出 (#48) ([@andrewbudge](https://github.com/andrewbudge)) ([#48](https://github.com/Traitome/oxo-flow/pull/48))

### 功能 {#features_42}

- 为 publish 增加 --with-lockfiles 标志，支持 conda 可复现性 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在清单中记录容器引用，缺少环境文件时警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 run 增加 --bundle 标志，增加 pull 子命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 重写 publish 以生成可验证的 .tar.zst 归档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 通过 -j 标志启用真正的并行执行 ([@ShixiangWang](https://github.com/ShixiangWang))
- 接入输出验证，增加 MambaBackend，修复容器 CWD ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_12}

- 更新 Cargo.lock ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_12}

- 删除未使用的逐规则工作目录字段 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_14}

- 为 publish/run --bundle/pull 增加边界情况测试 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.8.1] — 2026-06-22 {#081-2026-06-22}

### 错误修复 {#bug-fixes_49}

- 优化 Dockerfile，并将项目邮箱统一为 w_shixiang@163.com ([@ShixiangWang](https://github.com/ShixiangWang))
- 移除重复的 HTML 文档，并正确放置 Web API 章节 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_43}

- 在引用章节添加 oxo-flow bioRxiv 预印本 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 CLI/API 精简为简明介绍与文档链接 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面整理 CLI（31 个命令）与 API（48 个端点），加入搜索、折叠和分类 ([@ShixiangWang](https://github.com/ShixiangWang))
- 弱化临床级报告表述，改为可复现性/报告 ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_6}

- 仅需一个指标时避免调用 sysinfo System::new_all() (#46) ([@andrewbudge](https://github.com/andrewbudge)) ([#46](https://github.com/Traitome/oxo-flow/pull/46))

## [0.8.0] — 2026-06-14 {#080-2026-06-14}

### 错误修复 {#bug-fixes_50}

- 解决全部审计问题——Makefile 制表符、suite.py 变量遮蔽、版本引用、Snakemake ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_44}

- 添加 CONTRIBUTING.md 和 SECURITY.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面改版落地页——AI Companion、当前 API、React 技术栈 ([@ShixiangWang](https://github.com/ShixiangWang))
- 全面改版 README——AI Companion、当前 API、清理重复内容 ([@ShixiangWang](https://github.com/ShixiangWang))
- 部署指南、AI 提供商环境变量、界面优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加云存储参考文档，更新 LIMITATIONS.md 和导航 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_43}

- AI 配置 API、运行时提供商切换、Docker 部署、界面优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- Docker 部署、自定义 AI URL、前端服务 ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 提供商抽象层，支持 Claude/OpenAI/Ollama ([@ShixiangWang](https://github.com/ShixiangWang))
- AI 原生流水线平台，提供结构化结果和 Web 前端 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 实现真正的 S3/GCS 存储后端，扩展 webhook 与插件测试，添加基准测试 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_25}

- 添加剩余前端配置文件 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_13}

- Feat/v0.8 确定性核心 (#45) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#45](https://github.com/Traitome/oxo-flow/pull/45))
- 添加宏/对比基准测试，版本升级到 0.8.0 ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_7}

- **基准：** 将基准测试重构为模块化套件，包含 35 项微基准测试 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.7.0] — 2026-05-25 {#070-2026-05-25}

### 错误修复 {#bug-fixes_51}

- 解决一致性审计发现的文档/代码差异 ([@ShixiangWang](https://github.com/ShixiangWang))
- format_workflow 使用 serde 序列化，修复示例工作流 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决核心、Web 和插件中全部剩余代码审计问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- --as-include 跳过 E010，修复重复 GPU 标志、转义报告 HTML、尊重规则重试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 执行重试循环尊重规则级 retries 字段 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完善安全模式，验证 export/package 格式参数 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决生产就绪审计发现的 5 项功能缺口 ([@ShixiangWang](https://github.com/ShixiangWang))
- 通配符约束改为过滤而非失败，可选规则在输入缺失时警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 改进目标解析体验和环境列表，修复 CI 问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 解决生产就绪审计发现的 6 个缺陷 ([@ShixiangWang](https://github.com/ShixiangWang))
- 消除 CLI unwrap 风险，改进核心配置 expect ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 通过测试驱动方式全面修复发现的 9 个问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** 为 Dockerfile 添加 CMD 以改善体验 ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** 添加 cargo install，并为 Singularity def 安装增加回退方案 ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** Dockerfile 使用 cargo install，并提供 GitHub release 回退 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 防止工作流名称经 onclick 处理函数导致 XSS ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_45}

- 全面重写 JSON Schema，修复全部 CLI 和格式文档缺口 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在工作流格式规范中补充缺失的规则字段、env_groups、genome_build ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加多用户 Web 系统设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在 Web API 文档中添加安全模型和 DELETE 端点 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_44}

- 浅色主题、许可证上传 Web 界面、CLI license 命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 内嵌默认学术许可证及商业使用提示 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 完整多用户 Web 系统，包含用户管理、HPC、模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加 Slurm/PBS 监控的 HPC 调度器集成 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加支持 cron 的定时工作流运行 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加 P2 企业治理与模板库功能 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 模块化处理器并添加 maud 模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** SaveWorkflowRequest 添加可选 id 字段以支持 upsert ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** 在 Dockerfile 和 Singularity def 中添加 oxo-flow 二进制安装 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加新建工作流按钮、自动清空保存名称、体验优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 在编辑器中添加 Dockerfile 导出按钮和模态框 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 用模态登录表单替换 prompt() 登录 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加工作流删除、SSE 实时更新和编辑器模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 为 Web 二进制添加 CLI 参数解析，更新完整 API 文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 添加 GET /api/workflows/saved/{id} 端点与加载到编辑器功能 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 专业深色主题 Command Center SPA 前端 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 完整工作流生命周期 API、工作区隔离和 20 用户模拟 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_26}

- 修复 simulation_20users 中全部 16 个未使用变量警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复 make ci——移除孤立注释，修复 clippy 警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 处理器去重后移除 15 条孤立文档注释 ([@ShixiangWang](https://github.com/ShixiangWang))
- 移除 e2e-playwright 测试套件 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 e2e gitignore，纳入日志和锁文件 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 web crate 的 clap 依赖更新 Cargo.lock ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_13}

- **Web：** 移除 1101 行重复代码、失效的 maud 模板和 partial ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 移除 31 个重复处理器，添加 DAG 可视化和模板 CRUD 界面 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 将前端拆分为 index.html + app.js ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_15}

- **Web：** 为多用户 Web 系统添加 Playwright E2E 测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 从专家视角添加 20 个真实用户场景测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** 添加 Dockerfile 和 Singularity def 中 oxo-flow 安装测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 为保存/加载/删除和完整运行周期添加 E2E 生命周期测试 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.6.1] — 2026-05-24 {#061-2026-05-24}

### 错误修复 {#bug-fixes_52}

- 将静默的检查点保存失败改为 tracing 警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 改进资源检测、检查点跳过、错误级联和验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- 工作区测试使用 tempdir 以提高 CI 可靠性 ([@ShixiangWang](https://github.com/ShixiangWang))
- 允许规则名包含冒号，并添加 include E2E 测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 从 YAML 内容而非文件扩展名解析 conda 环境名称 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_46}

- 修复 README 准确性、serve base_path 透传和失效链接 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加缺失的 history 命令参考页 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 plugin-system.md 以反映完整实现 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修正 plugin-system.md 以反映实际实现状态 ([@ShixiangWang](https://github.com/ShixiangWang))
- 命令数更新为 31（新增 history 命令） ([@ShixiangWang](https://github.com/ShixiangWang))
- 为全部 29 个命令添加 CLI 参考页 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_45}

- 基于子进程的动态插件加载 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完整插件系统，支持发现、TOML 集成和签名 ([@ShixiangWang](https://github.com/ShixiangWang))
- 重试持久化、插件 trait、i18n 报告、输入测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 带大小验的输出验证、watch --run 标志 ([@ShixiangWang](https://github.com/ShixiangWang))
- history 命令、清理确认、插件设计文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run 执行提示、死锁诊断改进 ([@ShixiangWang](https://github.com/ShixiangWang))
- 自动创建输出目录、watch dry-run、错误测试覆盖 ([@ShixiangWang](https://github.com/ShixiangWang))
- 进度 ETA、dry-run 输入状态、彩色 diff、错误测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- dry-run 资源摘要、输出验证、弃用项清理 ([@ShixiangWang](https://github.com/ShixiangWang))
- 输入文件存在性检查与 --quiet 横幅抑制 ([@ShixiangWang](https://github.com/ShixiangWang))
- 增强 dry-run 输出并更新 CITATION.cff ([@ShixiangWang](https://github.com/ShixiangWang))
- Transform 运算符测试与优先事项完善 ([@ShixiangWang](https://github.com/ShixiangWang))
- 资源耗尽提示与增强的 test 命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 环境错误提示、web crate 测试、改进的 init 模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- 改进 oxo-flow init 模板，加入 shell 参考和中国镜像 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_27}

- 修复过期的版本引用和文档一致性问题 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_14}

- 更新 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.6.0] — 2026-05-21 {#060-2026-05-21}

### 错误修复 {#bug-fixes_53}

- 落地页渲染、徽章和过期内容 ([@ShixiangWang](https://github.com/ShixiangWang))
- publish 命令崩溃和文档准确性 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_47}

- 添加 BLIT 引用并优化落地页徽章 ([@ShixiangWang](https://github.com/ShixiangWang))
- 重构临床报告，并同步 README 中的 CLI 命令 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_15}

- 测试/真实数据验证 (#43) ([@ShixiangWang](https://github.com/ShixiangWang)) ([#43](https://github.com/Traitome/oxo-flow/pull/43))

## [0.5.5] — 2026-05-20 {#055-2026-05-20}

### 错误修复 {#bug-fixes_54}

- 解决 30 用户模拟测试发现的缺陷 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决关键缺陷、集成安全代码、添加测试、更新依赖并修复 README ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_48}

- 修复剩余过期子命令计数，并添加 cargo install 说明 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_46}

- 自动创建输出目录，并添加 dry-run shell 安全检查 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_16}

- 将 AI agent 文档整合到 AGENTS.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 README.md ([@ShixiangWang](https://github.com/ShixiangWang))

### 样式 {#styling_8}

- 修复输出目录创建相关的 cargo fmt 格式 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.5.4] — 2026-05-19 {#054-2026-05-19}

### CI/CD {#cicd_14}

- 从构建/发布/发布流水线中移除 Venus ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_49}

- 添加 Venus 抽取设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_28}

- 从 oxo-flow 仓库彻底移除 Venus ([@ShixiangWang](https://github.com/ShixiangWang))
- 移除 Venus CLI 集成测试，将 oxo-flow-venus 加入 gitignore ([@ShixiangWang](https://github.com/ShixiangWang))
- 抽取后移除 Venus 集成测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 Venus 抽取为独立仓库 oxo-flow-venus ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_17}

- 更新 Cargo.lock ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.5.3] — 2026-05-18 {#053-2026-05-18}

### 错误修复 {#bug-fixes_55}

- 解决 Rust 1.95 的 clippy 错误并更新测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将 schema 文件纳入 CLI crate，修复 cargo package 构建 (#42) ([@Copilot](https://github.com/Copilot)) ([#42](https://github.com/Traitome/oxo-flow/pull/42))

### 文档 {#documentation_50}

- 补充可选规则、目录输入和 E010 测试的缺失文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在 README 中记录新功能 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 oxo-flow 优化实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 oxo-flow 优化设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 circRNA 流水线实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 circRNA 流水线设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_47}

- **规则：** 为 FilePatterns 添加 Dir 变体以支持目录输入 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 实现可选规则跳过逻辑 ([@ShixiangWang](https://github.com/ShixiangWang))
- **规则：** 添加 optional 字段以支持缺失时跳过 ([@ShixiangWang](https://github.com/ShixiangWang))
- **格式：** 添加未定义 env_group 引用验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 添加 env_groups 以共享环境 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 添加自动扩缩容辅助函数 ([@ShixiangWang](https://github.com/ShixiangWang))
- **规则：** 添加 AutoScale 类型以支持资源自动扩缩容 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 添加 reference_dir 字段并自动推导 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 实现 --as-include 验证模式 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 为 validate 命令添加 --as-include 标志 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 增强临床工作流支持和宽松通配符展开 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_29}

- 修复 clippy 警告并确保 CI 通过 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_16}

- **配置：** 添加 reference_dir 推导测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 添加 --as-include 验证测试 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.5.2] — 2026-05-18 {#052-2026-05-18}

### 错误修复 {#bug-fixes_56}

- 抑制 aws-sdk-s3 传递依赖引起的 rustls-webpki 审计警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 允许 shell 模板使用 $(…)；验证通配符注入；修复 dry-run when；修复示例工作流 (#40) ([@Copilot](https://github.com/Copilot)) ([#40](https://github.com/Traitome/oxo-flow/pull/40))

### 文档 {#documentation_51}

- 审计并清理文档，解决实现不一致问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- 清理并修复全部 .md 文件的问题 (#41) ([@Copilot](https://github.com/Copilot)) ([#41](https://github.com/Traitome/oxo-flow/pull/41))

### 功能 {#features_48}

- 40 用户综合测试问题 100% 解决——安全、存储、CLI、文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 100 用户综合评审问题 100% 解决 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决 100 用户综合评审的前 10 项优先行动 ([@ShixiangWang](https://github.com/ShixiangWang))
- 切换到 rustls，优化热点路径，更新文档和依赖 ([@ShixiangWang](https://github.com/ShixiangWang))
- 30 位专家综合评审、依赖升级、性能优化和文档更新 ([@ShixiangWang](https://github.com/ShixiangWang))
- 实施路线图 9.6 阶段事项和性能优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 30 位专家用户旅程评审、性能优化和文档改进 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为规则实现命名输入和输出 ([@ShixiangWang](https://github.com/ShixiangWang))
- 处理模拟用户评审意见并进行全面优化 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_30}

- 修复 CI 报告的 lint 和格式问题 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_18}

- 添加认证、CORS 和 schema；移除评审文件 ([@ShixiangWang](https://github.com/ShixiangWang))

### 性能 {#performance_8}

- 优化通配符展开引擎并整合 9.6 阶段 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.5.1] — 2026-05-17 {#051-2026-05-17}

### 错误修复 {#bug-fixes_57}

- **命令行：** 为 profile show 添加 default 别名，为 config stats 添加 check 别名 ([@ShixiangWang](https://github.com/ShixiangWang))
- **文档：** 在操作指南中添加 pairs_file/pairs_pattern/sample_groups_file ([@ShixiangWang](https://github.com/ShixiangWang))
- **文档：** 示例工作流链接使用绝对 GitHub URL ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_52}

- 在 pairs 表文档中添加 metadata 字段 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_49}

- **批处理：** 使用 Semaphore 实现真正的并行执行 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 添加 pairs_pattern 以从文件系统自动发现配对 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 支持 pairs_file 和 sample_groups_file ([@ShixiangWang](https://github.com/ShixiangWang))
- **CI：** 版本升级时自动更新文档版本引用 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.5.0] — 2026-05-16 {#050-2026-05-16}

### 错误修复 {#bug-fixes_58}

- 修正 cargo-audit 配置格式 ([@ShixiangWang](https://github.com/ShixiangWang))
- 处理 30 位专家评审发现的全部问题 ([@ShixiangWang](https://github.com/ShixiangWang))
- **venus：** 在生成的工作流元数据中添加 interpreter_map ([@ShixiangWang](https://github.com/ShixiangWang))
- **安全：** 放宽对 &&、|| 和管道的 shell 验证 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 移除失败时的重复资源释放 ([@ShixiangWang](https://github.com/ShixiangWang))
- 简化 build_script_command 以避免 clippy 警告 ([@ShixiangWang](https://github.com/ShixiangWang))

### CI/CD {#cicd_15}

- 安全审计失败时阻断流水线 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_53}

- 版本引用从 0.4.1 更新为 0.4.2 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 CLI 子命令计数并添加 batch 引用 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 30 位专家综合评估报告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 文档更新 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 30 位专家评估报告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 改进快速开始中的图可视化章节 ([@ShixiangWang](https://github.com/ShixiangWang))
- 修复重复的 [rules.resources] TOML 语法错误 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在工作流格式参考中添加脚本执行和全部缺失的 Rule 字段 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加非 shell 语言支持设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- 在工作流格式参考中添加资源管理章节 ([@ShixiangWang](https://github.com/ShixiangWang))
- 编写资源调优最佳实践指南 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加资源管理实施计划 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加资源管理评审设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))
- **设计：** 添加 transform 运算符设计规范 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_50}

- **命令行：** 添加 batch 子命令以并行执行任务 ([@ShixiangWang](https://github.com/ShixiangWang))
- 完善规则生命周期钩子、环境注入和自定义解释器 ([@ShixiangWang](https://github.com/ShixiangWang))
- **配置：** 修复包含规则中 depends_on 的命名空间前缀 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 为 run 命令执行跟踪添加进度条 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 为 cluster submit 添加 --pending-timeout 选项 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 为 clean 命令添加 --orphans 选项 ([@ShixiangWang](https://github.com/ShixiangWang))
- **lint：** 添加钩子命令安全验证（W020-W022） ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 实现脚本执行，包括解释器检测和顺序执行 shell+script ([@ShixiangWang](https://github.com/ShixiangWang))
- 为脚本执行添加 interpreter 和 interpreter_map 字段 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加磁盘空间预检和资源摘要 ([@ShixiangWang](https://github.com/ShixiangWang))
- **调度器：** 实现 ResourceHint 内存估算 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 添加资源分配结构化日志 ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 增强 SLURM/PBS/SGE 的 GPU 规范转换 ([@ShixiangWang](https://github.com/ShixiangWang))
- **调度器：** 添加系统容量验证并给出警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 添加进程组超时和失败清理 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 使用 sysinfo 进行跨平台内存检测 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为资源管理添加 sysinfo、nix、fs2 依赖 ([@ShixiangWang](https://github.com/ShixiangWang))
- **核心：** 为 scatter-gather 实现统一 transform 运算符 ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_31}

- 在示例工作流输出中忽略 hello.txt ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_19}

- 移除 Windows CI 作业和平台引用 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 README.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 oxo-flow 标志 SVG ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 cargo audit 配置 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 验证解释器路径安全性 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 阻止工作目录之外的绝对路径 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 验证钩子命令以防止注入 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 添加 validate_shell_safety 以阻止危险模式 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 pre_exec 钩子以及清理/资源相关变更 ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_14}

- 为解释器函数添加 #[must_use] 属性 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_17}

- **批处理：** 添加全面单元测试并更新文档导航 ([@ShixiangWang](https://github.com/ShixiangWang))
- **执行器：** 添加解释器检测和脚本执行测试 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.4.2] — 2026-05-16 {#042-2026-05-16}

### 错误修复 {#bug-fixes_59}

- **验证：** 将 pairs/sample_groups 通配符排除在 E003 之外 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 执行器以优雅错误处理替代 panic ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 在 dry-run 和 debug 命令中应用默认值与模板 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 集群命令失败时正确返回退出码，并处理空检查点 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_54}

- 修正安装包名称并添加安全限制 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 config get/set 命令并解释 dependencies 指标 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新过期的 CLI 文档 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_51}

- **命令行：** 添加 config get 和 set 命令 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_20}

- 更新 README.md ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.4.1] — 2026-05-16 {#041-2026-05-16}

### 错误修复 {#bug-fixes_60}

- **执行器：** 实现重试循环和钩子执行 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.4.0] — 2026-05-16 {#040-2026-05-16}

### 错误修复 {#bug-fixes_61}

- 在集群提交脚本中展开占位符 ([@ShixiangWang](https://github.com/ShixiangWang))
- 处理用户模拟测试发现的关键缺陷 ([@ShixiangWang](https://github.com/ShixiangWang))
- 移除未使用的辅助函数并修复 unused_mut 警告 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为线程安全的数据库初始化添加异步互斥锁守卫 ([@ShixiangWang](https://github.com/ShixiangWang))
- 测试使用进程专属的临时数据库 ([@ShixiangWang](https://github.com/ShixiangWang))
- 解决测试数据库初始化竞态 ([@ShixiangWang](https://github.com/ShixiangWang))
- Walltime 测试并支持 d 后缀 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 Resources Default 添加 partition 字段并更新测试 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 解决模态框 CSS 优先级问题并完善界面功能 ([@ShixiangWang](https://github.com/ShixiangWang))

### 文档 {#documentation_55}

- 重新设计可独立执行的测试套件 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加包含 120 多个场景的全面测试套件 ([@ShixiangWang](https://github.com/ShixiangWang))
- 将初级用户评审问题标记为已解决 ([@ShixiangWang](https://github.com/ShixiangWang))

### 功能 {#features_52}

- 实现持久检查点，修复模块化 include，减少 TOML 噪声 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 oxo-flow 添加 81 项新综合测试（共 145 项，覆盖 CLI、核心、Venus、生物信息学） (#39) ([@Copilot](https://github.com/Copilot)) ([#39](https://github.com/Traitome/oxo-flow/pull/39))
- **临床：** SHA-256 校验和与来源信息持久化 ([@ShixiangWang](https://github.com/ShixiangWang))
- **验证：** 集成 validate_format() 和秘密扫描 ([@ShixiangWang](https://github.com/ShixiangWang))
- **容器：** 为容器生成添加 GPU 支持 ([@ShixiangWang](https://github.com/ShixiangWang))
- **集群：** 添加 GPU 指令、逐规则 walltime、模块和日志 ([@ShixiangWang](https://github.com/ShixiangWang))
- **生物信息学：** 处理生物信息学专家评审意见 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 实现关键 Web API 增强 ([@ShixiangWang](https://github.com/ShixiangWang))
- 实现高级用户功能 ([@ShixiangWang](https://github.com/ShixiangWang))
- 处理初级用户评审的全部问题并泛化术语 ([@ShixiangWang](https://github.com/ShixiangWang))
- 实现 WC-01 肿瘤-正常配对、WC-02 样本组、WF-01 条件规则 (#38) ([@Copilot](https://github.com/Copilot)) ([#38](https://github.com/Traitome/oxo-flow/pull/38))
- run 和 dry-run 命令的工作流参数改为可选 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 `run` 和 `dry-run` 实现基于目标的部分工作流执行 (#37) ([@Copilot](https://github.com/Copilot)) ([#37](https://github.com/Traitome/oxo-flow/pull/37))
- 实施 20 角色开发计划第一阶段，增强 CLI 安全性和易用性 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 ANSI 颜色并修复 ASCII 图输出的框线对齐 ([@ShixiangWang](https://github.com/ShixiangWang))
- **命令行：** 为 oxo-flow graph 添加 ASCII 终端图输出 ([@ShixiangWang](https://github.com/ShixiangWang))
- **Web：** 完成工业级 Web 界面系统（第 10 阶段） ([@ShixiangWang](https://github.com/ShixiangWang))

### 维护 {#maintenance_32}

- 审计清理与现代化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 移除综合测试套件文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 为 sha2 依赖更新 Cargo.lock ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_21}

- 移除过时的设计文档 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加多专家设计评审文档 ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.3.1] — 2026-05-13 {#031-2026-05-13}

### 错误修复 {#bug-fixes_62}

- 处理安全、代码质量、流水线正确性和文档方面的全部 32 个评审问题 (#34) ([@Copilot](https://github.com/Copilot)) ([#34](https://github.com/Traitome/oxo-flow/pull/34))

### 文档 {#documentation_56}

- 通过 snippets include 将文档更新日志与根 CHANGELOG.md 同步 (#35) ([@Copilot](https://github.com/Copilot)) ([#35](https://github.com/Traitome/oxo-flow/pull/35))

### 功能 {#features_53}

- **Web：** 添加请求数和活跃工作流指标，并由前端自动刷新 ([@ShixiangWang](https://github.com/ShixiangWang))

### 其他变更 {#other-changes_22}

- 添加 Graphviz 安装文档并更新构建命令 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 CLI 文档，文档版本升级到 v0.3.0 ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 README.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 更新 README.md ([@ShixiangWang](https://github.com/ShixiangWang))

### 重构 {#refactoring_15}

- 应用专家评审优化 ([@ShixiangWang](https://github.com/ShixiangWang))
- 所有事项完成后移除 TODO.md ([@ShixiangWang](https://github.com/ShixiangWang))

## [0.3.0] — 2026-04-07 {#030-2026-04-07}

### 错误修复 {#bug-fixes_63}

- 模板变量替换、DOT 图标签和可选环境检查工作流 ([@Copilot](https://github.com/Copilot))

### 功能 {#features_54}

- 增强错误类型、重新导出公共 API、更新文档 ([@Copilot](https://github.com/Copilot))
- **通配符：** 添加正则约束验证和 pattern-to-regex 文件发现 ([@Copilot](https://github.com/Copilot))
- 添加参考数据库跟踪、数据血缘和扩展作业状态 ([@Copilot](https://github.com/Copilot))
- **核心：** 添加 GpuSpec、ResourceHint 和带 builder 方法的新 Rule 字段 ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_23}

- 添加 debug 子命令和项目根目录检测工具 ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))

### 重构 {#refactoring_16}

- 处理代码评审意见——使用导入的 HashMap 和 all_known_backends() ([@Copilot](https://github.com/Copilot))

## [0.2.0] — 2026-04-06 {#020-2026-04-06}

### 错误修复 {#bug-fixes_64}

- touch 的路径穿越防护、duration 解析的溢出防护 ([@Copilot](https://github.com/Copilot))

### CI/CD {#cicd_16}

- 添加 Windows ARM64、i686 Windows 和 ARMv7 Linux 发布目标 ([@Copilot](https://github.com/Copilot))

### 功能 {#features_55}

- 添加 Rule depends_on/retry_delay/workdir/hooks、DAG critical_path、格式 diff/lint 代码 ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_24}

- 为新功能添加全面测试 ([@Copilot](https://github.com/Copilot))
- 修正汇总统计以匹配实际意见数（共 89 条） ([@Copilot](https://github.com/Copilot))
- 添加全面的专家小组评估 TODO.md ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))

## [0.1.3] — 2026-04-06 {#013-2026-04-06}

### 错误修复 {#bug-fixes_65}

- 将 venus crate 重命名为 oxo-flow-venus，避免 crates.io 名称冲突 ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_25}

- 初始计划 ([@Copilot](https://github.com/Copilot))

## [0.1.2] — 2026-04-06 {#012-2026-04-06}

### 错误修复 {#bug-fixes_66}

- 为工作区路径依赖添加版本号，以便发布到 crates.io ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_26}

- 初始计划 ([@Copilot](https://github.com/Copilot))

## [0.1.1] — 2026-04-06 {#011-2026-04-06}

### CI/CD {#cicd_17}

- 将已弃用的 macos-13 替换为 macos-latest，交叉编译到 x86_64 ([@Copilot](https://github.com/Copilot))
- 修复发布和 crates.io 发布被已取消构建阻断的问题 ([@Copilot](https://github.com/Copilot))

### 文档 {#documentation_57}

- 修正数字格式（1 000 → 1,000） ([@Copilot](https://github.com/Copilot))
- 更新落地页以准确反映仓库状态 ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_27}

- 初始计划 ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))

## [0.1.0] — 2026-04-06 {#010-2026-04-06}

### 错误修复 {#bug-fixes_67}

- 处理代码评审反馈——XSS、事件处理、凭据文档 ([@Copilot](https://github.com/Copilot))
- 处理代码评审反馈——改进测试注释、修复 bismark 路径、添加转义文档 ([@Copilot](https://github.com/Copilot))

### 构建 {#build}

- 所有 crate 使用工作区版本继承，更新 CI sync-version ([@Copilot](https://github.com/Copilot))

### CI/CD {#cicd_18}

- pull_request 事件跳过重型构建作业，防止运行缓慢或被取消 ([@Copilot](https://github.com/Copilot))
- 优化 CI 工作流，确保可靠构建和 crates.io 发布 ([@Copilot](https://github.com/Copilot))

### 文档 {#documentation_58}

- 添加 TODO.md 引用的缺失文档文件 ([@Copilot](https://github.com/Copilot))
- 用全面的 30 专家评估报告替换 TODO.md ([@Copilot](https://github.com/Copilot))
- 更新 TODO.md 以标记已完成事项 ([@Copilot](https://github.com/Copilot))
- 添加完整文档网站，使用 MkDocs Material，包含落地页、教程、命令参考和架构文档 ([@Copilot](https://github.com/Copilot))
- 修复快速开始教程语法 ([@Copilot](https://github.com/Copilot))
- 创建完整文档网站 ([@Copilot](https://github.com/Copilot))
- 添加 CHANGELOG、CITATION、CODE_OF_CONDUCT、CONTRIBUTING、cliff.toml 和 CI/CD 流水线 ([@Copilot](https://github.com/Copilot))

### 功能 {#features_56}

- **Web：** 添加内存速率限制器和优雅关闭 ([@Copilot](https://github.com/Copilot))
- **容器：** 添加多阶段构建、rootless 支持、健康检查和 docker run 命令 ([@Copilot](https://github.com/Copilot))
- **核心：** 添加类型系统功能——WorkflowState、RuleBuilder、newtypes、临床类型 ([@Copilot](https://github.com/Copilot))
- 集成 oxo-license，添加认证/登录系统、export/cluster CLI 子命令 ([@Copilot](https://github.com/Copilot))
- **核心：** 全面增强 oxo-flow-core ([@Copilot](https://github.com/Copilot))
- 增强科学传播信息，在 README/文档中添加画廊，添加 CLI 集成测试 ([@Copilot](https://github.com/Copilot))
- 添加包含 8 个示例的工作流画廊，从基础到多组学，并附文档和测试 ([@Copilot](https://github.com/Copilot))
- 移除所有 Snakemake 引用，确立创新优先的传播信息 ([@Copilot](https://github.com/Copilot))
- 改进验证、来源信息、诊断和 DAG 指标 ([@Copilot](https://github.com/Copilot))
- **Web：** 添加内嵌前端、新 API 端点、SSE 和 base path 支持 ([@Copilot](https://github.com/Copilot))
- **命令行：** 添加 Format、Lint、Profile 和 Config 子命令 ([@Copilot](https://github.com/Copilot))
- **核心：** 添加 resolve_includes、执行组验证、条件执行、schema 验证和增强格式化 ([@Copilot](https://github.com/Copilot))
- 添加 scatter/gather、when、temp/protected output、input_function、retries、include、执行组 ([@Copilot](https://github.com/Copilot))
- 添加 .oxoflow 验证、lint 和格式化的 format 模块 ([@Copilot](https://github.com/Copilot))
- 添加请求 ID 中间件、export 端点和 CLI retry/timeout 标志 ([@Copilot](https://github.com/Copilot))
- 添加优先级调度、临床报告章节和 CNV/MSI/TMB 流水线步骤 ([@Copilot](https://github.com/Copilot))
- **执行器：** 实现重试逻辑、超时执行和输出验证 ([@Copilot](https://github.com/Copilot))
- **核心：** 添加错误变体、apply_defaults、parallel_groups、规则验证 ([@Copilot](https://github.com/Copilot))
- **命令行：** 增强 clean、init，添加补全和 verbose 标志 ([@Copilot](https://github.com/Copilot))
- **容器：** 添加 pixi 支持、extra_packages、compose 文件和改进的 singularity def ([@Copilot](https://github.com/Copilot))
- **Web：** 添加 CORS、run、version 和 clean 端点 ([@Copilot](https://github.com/Copilot))
- **venus：** 添加 VenusPipelineBuilder 和 .oxoflow 生成 ([@Copilot](https://github.com/Copilot))
- **Web：** 添加完整 REST API，包括 validate、parse、DAG、dry-run 和 report 端点 ([@Copilot](https://github.com/Copilot))
- **报告：** 添加 Tera 模板引擎和临床报告组件 ([@Copilot](https://github.com/Copilot))
- 添加集群执行后端和执行器检查点 ([@Copilot](https://github.com/Copilot))
- **环境：** 添加 setup/teardown 命令、缓存键和 EnvironmentCache ([@Copilot](https://github.com/Copilot))
- 初始化 oxo-flow 项目，包含核心库、CLI、Web 和 venus 流水线 ([@Copilot](https://github.com/Copilot))

### 维护 {#maintenance_33}

- 将 Rust edition 从 2021 更新为 2024，并修复 clippy/fmt 问题 ([@Copilot](https://github.com/Copilot))

### 其他变更 {#other-changes_28}

- 向 TODO.md 添加 303 条实现笔记；更新 README、CONTRIBUTING 文档 ([@Copilot](https://github.com/Copilot))
- 第 7 阶段：添加 32 项新测试（临床类型、builder、安全、压力、格式、容器） ([@Copilot](https://github.com/Copilot))
- 为 oxo-flow-core 添加验证和安全功能 ([@Copilot](https://github.com/Copilot))
- 添加核心安全属性：forbid(unsafe_code)、CLI 标志、#[must_use] ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))
- 添加全面 TODO.md，收录 30 个模拟领域专家的 300 多条意见 ([@Copilot](https://github.com/Copilot))
- 添加全面 TODO.md，收录 30 个领域视角的 300 个专家评审事项 ([@Copilot](https://github.com/Copilot))
- 添加 TODO.md，收录 30 位专家意见（150 个行动事项） ([@Copilot](https://github.com/Copilot))
- 删除 TODO.md ([@ShixiangWang](https://github.com/ShixiangWang))
- 为新字段的所有 Rule 构造器添加 ..Default::default() ([@Copilot](https://github.com/Copilot))
- 初始计划 ([@Copilot](https://github.com/Copilot))
- 将 README.md 替换为全面文档 ([@Copilot](https://github.com/Copilot))
- 为 oxo-flow-web 和 venus 添加二进制目标，创建双许可证文件 ([@Copilot](https://github.com/Copilot))
- 添加 TODO.md，包含 30 位专家评估和行动事项 ([@Copilot](https://github.com/Copilot))
- 更新 ([@ShixiangWang](https://github.com/ShixiangWang))
- 添加 paired_tumor_normal 示例、集成测试和用于工作区级测试的根包 ([@Copilot](https://github.com/Copilot))
- 30 位专家评估：全面升级——错误变体、配置默认值、DAG 并行组、规则验证、执行器重试/超时、优先级调度、临床报告、Venus CNV/MSI/TMB、Web export/请求 ID、CLI 重试/超时标志、示例、集成测试——231 项测试通过 ([@Copilot](https://github.com/Copilot))
- 多专家综合评估升级：执行器环境集成、Venus FilterMutectCalls/Strelka2、Web API CORS/run/clean/version 端点、容器多阶段构建、CLI clean/completions/init 增强、Venus 流水线文件、200 项测试通过 ([@Copilot](https://github.com/Copilot))
- 为 Web、venus 和环境模块添加全面测试 ([@Copilot](https://github.com/Copilot))
- 为 Venus 流水线添加 FilterMutectCalls、Strelka2、known_sites ([@Copilot](https://github.com/Copilot))
- 为执行器添加环境集成以及 retry/timeout 配置字段 ([@Copilot](https://github.com/Copilot))
- 第 7-8 阶段：Venus 流水线构建器、CLI status/clean 命令、增强的示例工作流、ROADMAP 更新 ([@Copilot](https://github.com/Copilot))
- 初始提交 ([@ShixiangWang](https://github.com/ShixiangWang))

### 测试 {#testing_18}

- 为 oxo-flow、venus 和 oxo-flow-web 添加 30 项 CLI 二进制集成测试 ([@Copilot](https://github.com/Copilot))

<!-- next-url -->
[0.38.1]: https://github.com/Traitome/oxo-flow/compare/v0.38.0...v0.38.1
[0.38.0]: https://github.com/Traitome/oxo-flow/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/Traitome/oxo-flow/compare/v0.36.1...v0.37.0
[0.36.1]: https://github.com/Traitome/oxo-flow/compare/v0.36.0...v0.36.1
[0.36.0]: https://github.com/Traitome/oxo-flow/compare/v0.35.1...v0.36.0
[0.35.1]: https://github.com/Traitome/oxo-flow/compare/v0.35.0...v0.35.1
[0.35.0]: https://github.com/Traitome/oxo-flow/compare/v0.34.1...v0.35.0
[0.34.1]: https://github.com/Traitome/oxo-flow/compare/v0.34.0...v0.34.1
[0.34.0]: https://github.com/Traitome/oxo-flow/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/Traitome/oxo-flow/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/Traitome/oxo-flow/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/Traitome/oxo-flow/compare/v0.30.1...v0.31.0
[0.30.1]: https://github.com/Traitome/oxo-flow/compare/v0.30.0...v0.30.1
[0.30.0]: https://github.com/Traitome/oxo-flow/compare/v0.29.1...v0.30.0
[0.29.1]: https://github.com/Traitome/oxo-flow/compare/v0.29.0...v0.29.1
[0.29.0]: https://github.com/Traitome/oxo-flow/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/Traitome/oxo-flow/compare/v0.27.0...v0.28.0
[0.27.0]: https://github.com/Traitome/oxo-flow/compare/v0.26.0...v0.27.0
[0.26.0]: https://github.com/Traitome/oxo-flow/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/Traitome/oxo-flow/compare/v0.24.1...v0.25.0
[0.24.1]: https://github.com/Traitome/oxo-flow/compare/v0.24.0...v0.24.1
[0.24.0]: https://github.com/Traitome/oxo-flow/compare/v0.23.2...v0.24.0
[0.23.2]: https://github.com/Traitome/oxo-flow/compare/v0.23.1...v0.23.2
[0.23.1]: https://github.com/Traitome/oxo-flow/compare/v0.23.0...v0.23.1
[0.23.0]: https://github.com/Traitome/oxo-flow/compare/v0.22.0...v0.23.0
[0.22.0]: https://github.com/Traitome/oxo-flow/compare/v0.21.2...v0.22.0
[0.21.2]: https://github.com/Traitome/oxo-flow/compare/v0.21.1...v0.21.2
[0.21.1]: https://github.com/Traitome/oxo-flow/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/Traitome/oxo-flow/compare/v0.20.1...v0.21.0
[0.20.1]: https://github.com/Traitome/oxo-flow/compare/v0.20.0...v0.20.1
[0.20.0]: https://github.com/Traitome/oxo-flow/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/Traitome/oxo-flow/compare/v0.18.2...v0.19.0
[0.18.2]: https://github.com/Traitome/oxo-flow/compare/v0.18.1...v0.18.2
[0.18.1]: https://github.com/Traitome/oxo-flow/compare/v0.18.0...v0.18.1
[0.18.0]: https://github.com/Traitome/oxo-flow/compare/v0.17.2...v0.18.0
[0.17.2]: https://github.com/Traitome/oxo-flow/compare/v0.17.1...v0.17.2
[0.17.1]: https://github.com/Traitome/oxo-flow/compare/v0.17.0...v0.17.1
[0.17.0]: https://github.com/Traitome/oxo-flow/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/Traitome/oxo-flow/compare/v0.14.1...v0.16.0
[0.14.1]: https://github.com/Traitome/oxo-flow/compare/v0.14.0...v0.14.1
[0.14.0]: https://github.com/Traitome/oxo-flow/compare/v0.13.1...v0.14.0
[0.13.1]: https://github.com/Traitome/oxo-flow/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/Traitome/oxo-flow/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/Traitome/oxo-flow/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/Traitome/oxo-flow/compare/v0.10.2...v0.11.0
[0.10.2]: https://github.com/Traitome/oxo-flow/compare/v0.10.1...v0.10.2
[0.10.1]: https://github.com/Traitome/oxo-flow/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/Traitome/oxo-flow/compare/v0.9.4...v0.10.0
[0.9.4]: https://github.com/Traitome/oxo-flow/compare/v0.9.3...v0.9.4
[0.9.3]: https://github.com/Traitome/oxo-flow/compare/v0.9.2...v0.9.3
[0.9.2]: https://github.com/Traitome/oxo-flow/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/Traitome/oxo-flow/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/Traitome/oxo-flow/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/Traitome/oxo-flow/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/Traitome/oxo-flow/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/Traitome/oxo-flow/compare/v0.6.1...v0.7.0
[0.6.1]: https://github.com/Traitome/oxo-flow/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/Traitome/oxo-flow/compare/v0.5.5...v0.6.0
[0.5.5]: https://github.com/Traitome/oxo-flow/compare/v0.5.4...v0.5.5
[0.5.4]: https://github.com/Traitome/oxo-flow/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/Traitome/oxo-flow/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/Traitome/oxo-flow/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/Traitome/oxo-flow/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/Traitome/oxo-flow/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/Traitome/oxo-flow/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/Traitome/oxo-flow/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/Traitome/oxo-flow/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/Traitome/oxo-flow/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Traitome/oxo-flow/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/Traitome/oxo-flow/compare/v0.1.3...v0.2.0
[0.1.3]: https://github.com/Traitome/oxo-flow/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/Traitome/oxo-flow/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/Traitome/oxo-flow/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Traitome/oxo-flow/releases/tag/v0.1.0
