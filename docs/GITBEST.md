# GitBest 开源目录

策展式开源项目目录,并入仪表盘「插件」页面区域(herdr/magpie 卡片下方)。
以高分开源项目为样本、HelloGitHub 的选题形态,提供分类浏览、搜索、星标排序,
并把项目一键登记进插件表。

## 功能

- **分类浏览**:10 个分类(AI/LLM、开发工具、数据库、自托管、安全、游戏/引擎、
  媒体处理、效率工具、学习资源、系统工具),侧栏 chips 筛选,显示每类项目数。
- **项目卡片**:项目名、一句话中文简介、GitHub 仓库链接(即"下载"入口,新窗口
  打开)、语言、星标徽章、精选标记、可选安装提示。
- **搜索 + 排序**:按项目名/简介/id/语言模糊搜索;默认按星标降序,可切名称排序、
  升降序。
- **星标刷新**:每日 04:00 UTC+8 自动刷新全表星标(GitHub API);也可手动触发。
- **并入插件**:每条目「并入插件」按钮 → `POST /pans/api/plugins`,把该项目登记进
  `pans_plugins` 登记表(id = `owner/repo`),出现在插件列表里。

## API

| 方法 | 路径 | 鉴权 | 说明 |
|------|------|------|------|
| GET | `/pans/api/gitbest/categories` | 无 | 分类列表(含每类项目数) |
| GET | `/pans/api/gitbest/projects?category=&q=&sort=stars\|name&order=asc\|desc` | 无 | 项目列表,默认 stars desc |
| POST | `/pans/api/gitbest/refresh` | Bearer | 手动触发一次全表星标刷新 |
| POST | `/pans/api/plugins` | Bearer | body `{repo_url}` 或 `{id}`;登记项目为插件(幂等) |

## 数据

- 迁移:`migrations/0019_gitbest.sql`(`pans_gitbest_categories` + `pans_gitbest_projects`,
  幂等可重跑)。
- 种子:`apps/pans-agent-osd/src/gitbest_seed.json`(include_str! 内嵌),启动时
  `INSERT ... ON CONFLICT DO NOTHING` 应用——**不覆盖已有行**,刷新后的星标在
  重启后保留。种子里星标一律为 0,真值由刷新器填入。

## GITHUB_TOKEN 复用

星标刷新器 `GitHubStarFetcher` 从环境变量 `GITHUB_TOKEN` 读取 token(与
evolution.rs 同一变量,不硬编码)。可选 `GITHUB_API_URL` 覆盖 API base
(测试用 wiremock 注入)。**无 token 时刷新循环保持空闲**(记一条日志,
fail-open),不阻塞启动、不 panic。

## 刷新策略

- 后台循环:每天 04:00 UTC+8 刷一次全表(记上次刷新日期,当天不重复)。
- **fail-open**:单个仓库拉取失败(无 token / 网络失败 / 404 / JSON 异常)→
  保留旧值 + 记日志,绝不中断整轮刷新。

## MVP 边界

- 「并入插件」**目前只登记、不安装代码**——把 `owner/repo` 写进 `pans_plugins`
  登记表(幂等),自动安装代码是未来功能。
- **发现新项目 = 未来功能**:当前目录靠种子数据策展,不做自动抓取。
- 星标数只在每日刷新时更新,非实时。