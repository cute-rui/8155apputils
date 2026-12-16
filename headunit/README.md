# 车机助手

安装包由 GitHub Actions 打出，文件名是 `headunit.apk`。装到车机上之后打开。第一页标题是 **车机助手**。三个按钮分别进入 **状态**、**传包** 和 **入口**。安卓和 iOS 用系统返回。桌面用页面上的 **返回**。

**状态** 里点 **刷新**。页面用可读的句子显示内存、存储、网速、IP、温控、CPU 频率和温度区。读不到的节点显示 `cpu=unread` 或 `zone=unread` 的说明。带 `error:` 的行原样显示。无头环境没有 JNI 时，内存、存储和网速是 `error: jni unavailable`，页面仍然能打开。

**传包** 里点 **开始接收**。车机监听 `0.0.0.0:8721`。另一台手机和车机在同一局域网时，用手机浏览器打开页面上的 `http://<车机 IP>:8721`，选择 `.apk` 上传。上传后点 **刷新列表**，再点该包的 **用浏览器打开**。车机浏览器打开 `http://127.0.0.1:8721/apk/<文件名>`。没有局域网地址时，页面写 **已经监听 8721，但没有局域网地址**。还没有包时写 **还没有收到安装包**。再点 **开始接收** 不会重新绑定。**停止接收** 只停止接受连接，已经保存的文件还在。

**入口** 有 **悬浮窗授权**、**无障碍设置**、**开发者选项** 和 **应用详情**。搜索框每次输入变化都会搜索。关键字为空时只显示收藏，不会列出全部 Activity。每条结果可以 **打开** 或 **收藏**。按钮下面显示方法返回的 `ok` 或 `error:`。

这一版不做这些 `app.md` 里的项：

- 悬浮窗 HUD
- 无障碍前台包名嗅探
- 包名蹭白名单
- 阶段三的前台服务，也就是锁车休眠 STR 之后的保活

```sh
nsh run                      # this machine's backend; --target ios, android, web, macos, linux, windows or gpui
nsh check                    # type checks App.tsx against the declarations generated from it
nsh test                     # App.test.tsx, headless (cargo test in ext/<crate> for the Rust); --target to run it on a platform
nsh package --target web     # or ios, android, macos, linux, windows
```

Rust 在 `ext/app-native`。类名是 `Assistant`，从 `app-native` 导入。`cargo test` 用临时目录读 sysfs 形状，不设置环境变量，也不绑定 8721。
