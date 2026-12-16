# 8155utils

两个可以安装的 Android 应用。手机用一个，车机用另一个。

| 应用 | 目录 | 包名 | 给谁用 |
|---|---|---|---|
| 传文件 | `phone-share` | `com.prolet.phoneshare` | 手机。点选文件后，别的设备打开屏幕上的地址下载。 |
| 车机助手 | `headunit` | `com.prolet.headunit` | 车机。看状态、收 apk、打开系统入口。 |

推送到 `main` 之后，GitHub Actions 跑 `nsh test`，再把每个应用打成只含 `arm64-v8a` 的 APK。产物在该次运行的 `apks` 里：`phone-share.apk` 和 `headunit.apk`。两个包都用发布证书签名。

把对应的 APK 拷到设备上安装。车机是骁龙 8155，只需要 arm64。
