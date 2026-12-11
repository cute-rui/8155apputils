# Android 车机助手 App 开发规划（无 ADB / 8155 适配版）

## 1. 项目定位与环境约束

* **硬件平台**：高通骁龙 8155（`arm64-v8a` 架构）。多数车型采用 **Hypervisor（QNX + Android）** 虚拟化架构，Android 层看到的 CPU 核数、内存与硬件节点可能经过隔离或裁剪，所有底层读取必须做好**异常兜底**。
* **权限边界**：标准普通 App（无 Root、无 ADB 提权）。能力上限取决于车机 ROM 保留的标准权限（悬浮窗、无障碍服务、使用情况访问权等）及未锁死的 `/sys` 只读节点。
* **本期范围**：仅聚焦 **资源占用监控** 与 **Debug / 第三方应用安装** 两大模块，暂不涉及桌面 Layout 修改。

---

## 2. 模块一：资源占用与硬件状态监控

由于 Android 8+ 的 SELinux 限制，普通 App 无法直接读取 `/proc/stat` 或其他进程的 CPU 占用。本模块采用 **“标准 API 兜底 + 硬件节点探测”** 的混合策略。

### 2.1 基础监控指标（标准 API，稳定可用）
* **内存监控**：通过 `ActivityManager.getMemoryInfo()` 获取 Android 虚拟机可用内存、总内存及低内存告警状态。
* **网络与信号**：
  * 定时采样 `TrafficStats.getTotalRxBytes()` / `getTotalTxBytes()` 计算实时上下行网速。
  * 通过 `ConnectivityManager` / `WifiManager` 显示当前局域网 IP、Wi-Fi/4G 信号强度及网络延迟。
* **存储空间**：通过 `StatFs` 监控 `/data` 分区剩余容量。
* **温控降频状态（Android 10+）**：调用 `PowerManager.getCurrentThermalStatus()` 获取系统级热节流等级（正常 / 轻度 / 中度 / 严重），无需特殊权限。

### 2.2 进阶硬件探测（需实机验证，带兜底逻辑）
* **CPU 负载估算**：尝试读取 `/sys/devices/system/cpu/cpu*/cpufreq/scaling_cur_freq` 与 `cpuinfo_max_freq`，通过“当前主频 / 最大主频”比例反映实时负载。
* **温度读取**：遍历 `/sys/class/thermal/thermal_zone*/temp` 与 `type`；若被 Hypervisor 或 SELinux 拦截，降级尝试读取 `BatteryManager.EXTRA_TEMPERATURE`（注意过滤厂商写死的固定假值）。
* **界面卡顿监测**：利用悬浮窗挂载 `Choreographer.FrameCallback`，统计帧回调间隔抖动，间接反映系统合成器是否出现明显掉帧卡顿。

### 2.3 呈现形式：轻量级悬浮 HUD
* 申请 `SYSTEM_ALERT_WINDOW` 权限，提供一个极简、可拖动、支持半透明与自动贴边隐藏的悬浮状态条。
* 默认仅展示核心 3~4 项指标（如：`CPU频率 | 剩余内存 | 温度 | 网速`），点击可展开详情面板。
* 布局需结合 `WindowInsets` 避让车机常驻的顶部状态栏和底部空调栏。

---

## 3. 模块二：Debug 工具箱与第三方应用安装

针对车机拦截非白名单来源安装的问题，普通 App 无法静默安装，核心思路为 **“探测系统隐藏入口 + 借壳白名单应用移交安装”**。

### 3.1 隐藏 Activity 探测器（核心调试工具）
* 声明 `QUERY_ALL_PACKAGES` 权限，扫描车机所有已安装系统包中 `exported="true"` 的 Activity。
* **内置高频快捷入口**：一键尝试拉起被车企隐藏的原生设置页面：
  * 悬浮窗授权页（`Settings.ACTION_MANAGE_OVERLAY_PERMISSION`）
  * 无障碍设置页（`Settings.ACTION_ACCESSIBILITY_SETTINGS`）
  * 开发者选项（`Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS`）
  * 应用详情与存储管理页
* **关键词过滤与收藏**：支持按 `setting`、`engineer`、`factory`、`install` 等关键词检索系统隐藏工程页，并将可用页面收藏为快捷卡片。

### 3.2 无 ADB 第三方应用安装方案（多路径尝试）
1. **局域网免 U 盘传包**：
   * App 内嵌轻量级 HTTP Server，车机与手机处于同一局域网（或连车机热点）时，手机扫码打开网页直接上传 `.apk` 文件至车机本地。
2. **绕过安装白名单的三种触发路径**：
   * **跳板移交（推荐优先测试）**：收到 APK 后不直接调起自身安装，而是生成本地下载链接（如 `http://127.0.0.1:端口/app.apk`）通过 Intent 交给**车机自带浏览器**打开触发下载安装，或通过 `FileProvider` 分享给白名单内的文件管理器/微信。
   * **显式拉起原生安装器**：扫描系统内是否残留 AOSP 原生 `com.android.packageinstaller`，尝试使用显式 `ComponentName` 直接传递 APK URI。
   * **包名蹭白名单（备选验证）**：若车机仅校验调用方包名字符串而不校验签名，可在编译期将助手 App 的 `applicationId` 改为白名单内且车机未预装的第三方应用包名进行测试。

### 3.3 前台包名与窗口嗅探器
* 借助无障碍服务（`AccessibilityService`）监听 `TYPE_WINDOW_STATE_CHANGED` 事件。
* 在悬浮窗中实时显示当前前台界面的 **`PackageName` + `ActivityName`**，方便快速摸清车机自带应用商店、设置、语音助手、360 环视等原生组件的真实包名，为后续调试和避让逻辑提供依据。

---

## 4. 分阶段开发推进计划

### 阶段一：实车“权限探针” Demo（1~2 天）
在投入 UI 开发前，先写一个极简测试包上车实测以下 4 项能力：
- [ ] 验证悬浮窗、无障碍服务、使用情况访问权等原生授权页能否正常拉起并生效。
- [ ] 打印 `/sys/devices/system/cpu/` 与 `/sys/class/thermal/` 下实际可读的节点清单。
- [ ] 导出所有系统包的 `exported="true"` Activity 列表，确认是否存在可用的工程模式或原生安装器。
- [ ] 测试“本地 HTTP 链接丢给自带浏览器下载安装”是否能绕过白名单拦截。

### 阶段二：核心功能落地（1~2 周）
- [ ] 完成资源监控核心数据层与轻量级悬浮 HUD。
- [ ] 完成局域网扫码传包服务 + 多路径安装触发器。
- [ ] 完成隐藏 Activity 搜索启动器与前台包名嗅探开关。

### 阶段三：车机场景稳定性打磨
- [ ] **后台保活**：引入带常驻通知的前台服务（Foreground Service），测试车机锁车休眠（STR 模式）15 分钟以上再上电后，进程与无障碍服务是否存活。
- [ ] **休眠唤醒恢复**：监听屏幕点亮与网络状态变化广播，上电后自动重建局域网 HTTP Server 与数据采样定时器。