# GravityHub Orca 插件 (`gravityhub-switcher`)

面向 [Orca](https://github.com/stablyai/orca) v2 插件系统的轻量可视化调度插件，直连本机 GravityHub (`http://127.0.0.1:3428`)，零密钥落盘、免构建加载。

## 核心功能

1. **右侧边栏账号看板**：实时查看 GravityHub 健康账号池的套餐档位（Ultra 20x / Ultra 5x / Pro）、模型完整度、5h/7d 剩余配额、独立代理绑定状态及桌面占用情况。
2. **多 Pane 真并行隔离 `agy`**：点击任意账号的「开隔离 agy」或顶部「自动新开 agy」，自动调用 GravityHub `POST /api/cli/slot` 准备独立 `USERPROFILE` + `SSH_CONNECTION`（以及账号专属 `HTTPS_PROXY` 独立出口）并在当前 Worktree 启动独立 `agy` 终端。
3. **Orca 原生启动自动拦截 (`agent.launch.before`)**：直接点击 Orca 原生新建 Antigravity 时，自动注入高余量空闲号（或面板锁定账号）的隔离环境与独立代理，无需手工配置。
4. **无重启切换原生主号**：点击「切原生主号」仅更新系统原生凭据（`restart_window: false`），绝不打断桌面端 Antigravity 主窗，供 Orca 原生 Chat 卡片使用。

## 安装与开发命令

```powershell
# 生成类型定义并运行单元测试
orca plugin types .
orca plugin test .
orca plugin check .

# 安装到本地 Orca（首次会输出授权指纹，按提示带 --approve 执行即可）
orca plugin install "./orca-plugin"
```
