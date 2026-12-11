//! Android calls go through `nsh::with_env` from `nsh-platform-android`.
//! That function attaches this thread to the process VM. This file does
//! not create a VM. `nsh-core` 0.9 has no JNI env of its own.

use nsh::jni::JNIEnv;
use nsh::jni::objects::{JObject, JString, JValue};

use crate::one_line;

const APP_ID: &str = "com.prolet.headunit";

pub fn memory_value() -> Result<String, String> {
    with_jni(read_memory)
}

pub fn storage_value() -> Result<String, String> {
    with_jni(read_storage)
}

pub fn traffic_totals() -> Result<(u64, u64), String> {
    with_jni(read_traffic)
}

pub fn thermal_value() -> Result<String, String> {
    with_jni(read_thermal)
}

pub fn open_view(url: &str) -> Result<(), String> {
    let url = url.to_owned();
    with_jni(|env| start_view(env, &url))
}

pub fn open_setting(which: &str) -> Result<(), String> {
    let (action, data) = match which {
        "overlay" => (
            "android.settings.action.MANAGE_OVERLAY_PERMISSION",
            Some(format!("package:{APP_ID}")),
        ),
        "accessibility" => ("android.settings.ACCESSIBILITY_SETTINGS", None),
        "developer" => ("android.settings.APPLICATION_DEVELOPMENT_SETTINGS", None),
        "apps" => (
            "android.settings.APPLICATION_DETAILS_SETTINGS",
            Some(format!("package:{APP_ID}")),
        ),
        _ => return Err("unknown setting".into()),
    };
    with_jni(|env| start_action(env, action, data.as_deref()))
}

pub fn launch(package: &str, class_name: &str) -> Result<(), String> {
    let package = package.to_owned();
    let class_name = class_name.to_owned();
    with_jni(|env| start_component(env, &package, &class_name))
}

pub fn query(keyword: &str) -> Result<Vec<(String, String, String)>, String> {
    let keyword = keyword.to_owned();
    with_jni(|env| query_activities(env, &keyword))
}

fn with_jni<T>(f: impl FnOnce(&mut JNIEnv) -> Result<T, String>) -> Result<T, String> {
    match nsh::with_env(|env| {
        let result = f(env);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        Ok(result)
    }) {
        Ok(result) => result,
        Err(err) => {
            let msg = one_line(&err.to_string());
            if msg.is_empty() {
                Err("jni unavailable".into())
            } else {
                Err(msg)
            }
        }
    }
}

fn jni_msg(env: &mut JNIEnv, err: nsh::jni::errors::Error) -> String {
    let _ = env.exception_clear();
    let msg = one_line(&err.to_string());
    if msg.is_empty() {
        "jni unavailable".into()
    } else {
        msg
    }
}

fn read_memory(env: &mut JNIEnv) -> Result<String, String> {
    let app = application(env)?;
    let service = jstring(env, "activity")?;
    let manager = call_object(
        env,
        &app,
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(service.as_ref())],
    )?;
    if manager.is_null() {
        return Err("no activity manager".into());
    }
    let class = env
        .find_class("android/app/ActivityManager$MemoryInfo")
        .map_err(|err| jni_msg(env, err))?;
    let info = env
        .new_object(class, "()V", &[])
        .map_err(|err| jni_msg(env, err))?;
    env.call_method(
        &manager,
        "getMemoryInfo",
        "(Landroid/app/ActivityManager$MemoryInfo;)V",
        &[JValue::Object(&info)],
    )
    .map_err(|err| jni_msg(env, err))?;
    let avail = long_field(env, &info, "availMem")?;
    let total = long_field(env, &info, "totalMem")?;
    let low = env
        .get_field(&info, "lowMemory", "Z")
        .map_err(|err| jni_msg(env, err))?
        .z()
        .map_err(|err| jni_msg(env, err))?;
    if avail < 0 || total < 0 {
        return Err("negative memory".into());
    }
    let low = if low { 1 } else { 0 };
    Ok(format!("{}/{}/{}", avail as u64 / 1024, total as u64 / 1024, low))
}

fn read_storage(env: &mut JNIEnv) -> Result<String, String> {
    let app = application(env)?;
    let dir = call_object(env, &app, "getFilesDir", "()Ljava/io/File;", &[])?;
    if dir.is_null() {
        return Err("no data directory".into());
    }
    let path = call_object(env, &dir, "getAbsolutePath", "()Ljava/lang/String;", &[])?;
    let stat_class = env
        .find_class("android/os/StatFs")
        .map_err(|err| jni_msg(env, err))?;
    let stat = env
        .new_object(
            stat_class,
            "(Ljava/lang/String;)V",
            &[JValue::Object(&path)],
        )
        .map_err(|err| jni_msg(env, err))?;
    let free = call_long(env, &stat, "getAvailableBytes", "()J")?;
    let total = call_long(env, &stat, "getTotalBytes", "()J")?;
    if free < 0 || total < 0 {
        return Err("negative storage".into());
    }
    Ok(format!("{}/{}", free as u64, total as u64))
}

fn read_traffic(env: &mut JNIEnv) -> Result<(u64, u64), String> {
    let class = env
        .find_class("android/net/TrafficStats")
        .map_err(|err| jni_msg(env, err))?;
    let rx = env
        .call_static_method(class, "getTotalRxBytes", "()J", &[])
        .map_err(|err| jni_msg(env, err))?
        .j()
        .map_err(|err| jni_msg(env, err))?;
    let class = env
        .find_class("android/net/TrafficStats")
        .map_err(|err| jni_msg(env, err))?;
    let tx = env
        .call_static_method(class, "getTotalTxBytes", "()J", &[])
        .map_err(|err| jni_msg(env, err))?
        .j()
        .map_err(|err| jni_msg(env, err))?;
    if rx < 0 || tx < 0 {
        return Err("traffic unsupported".into());
    }
    Ok((rx as u64, tx as u64))
}

fn read_thermal(env: &mut JNIEnv) -> Result<String, String> {
    let class = env
        .find_class("android/os/Build$VERSION")
        .map_err(|err| jni_msg(env, err))?;
    let sdk = env
        .get_static_field(class, "SDK_INT", "I")
        .map_err(|err| jni_msg(env, err))?
        .i()
        .map_err(|err| jni_msg(env, err))?;
    if sdk < 29 {
        return Ok("unavailable".into());
    }
    let app = application(env)?;
    let service = jstring(env, "power")?;
    let manager = call_object(
        env,
        &app,
        "getSystemService",
        "(Ljava/lang/String;)Ljava/lang/Object;",
        &[JValue::Object(service.as_ref())],
    )?;
    if manager.is_null() {
        return Err("no power manager".into());
    }
    let status = env
        .call_method(manager, "getCurrentThermalStatus", "()I", &[])
        .map_err(|err| jni_msg(env, err))?
        .i()
        .map_err(|err| jni_msg(env, err))?;
    if (0..=6).contains(&status) {
        Ok(status.to_string())
    } else {
        Err(format!("status {status}"))
    }
}

fn start_view(env: &mut JNIEnv, url: &str) -> Result<(), String> {
    start_action(env, "android.intent.action.VIEW", Some(url))
}

fn start_action(env: &mut JNIEnv, action: &str, data: Option<&str>) -> Result<(), String> {
    let app = application(env)?;
    let action = jstring(env, action)?;
    let class = env
        .find_class("android/content/Intent")
        .map_err(|err| jni_msg(env, err))?;
    let intent = env
        .new_object(class, "(Ljava/lang/String;)V", &[JValue::Object(action.as_ref())])
        .map_err(|err| jni_msg(env, err))?;
    if let Some(data) = data {
        let text = jstring(env, data)?;
        let uri_class = env
            .find_class("android/net/Uri")
            .map_err(|err| jni_msg(env, err))?;
        let uri = env
            .call_static_method(
                uri_class,
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(text.as_ref())],
            )
            .map_err(|err| jni_msg(env, err))?
            .l()
            .map_err(|err| jni_msg(env, err))?;
        env.call_method(
            &intent,
            "setData",
            "(Landroid/net/Uri;)Landroid/content/Intent;",
            &[JValue::Object(&uri)],
        )
        .map_err(|err| jni_msg(env, err))?;
    }
    add_new_task(env, &intent)?;
    start(env, &app, &intent)
}

fn start_component(env: &mut JNIEnv, package: &str, class_name: &str) -> Result<(), String> {
    let app = application(env)?;
    let class = env
        .find_class("android/content/Intent")
        .map_err(|err| jni_msg(env, err))?;
    let intent = env
        .new_object(class, "()V", &[])
        .map_err(|err| jni_msg(env, err))?;
    let package = jstring(env, package)?;
    let class_name = jstring(env, class_name)?;
    env.call_method(
        &intent,
        "setClassName",
        "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(package.as_ref()), JValue::Object(class_name.as_ref())],
    )
    .map_err(|err| jni_msg(env, err))?;
    add_new_task(env, &intent)?;
    start(env, &app, &intent)
}

fn add_new_task(env: &mut JNIEnv, intent: &JObject) -> Result<(), String> {
    env.call_method(
        intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(0x1000_0000)],
    )
    .map_err(|err| jni_msg(env, err))?;
    Ok(())
}

fn start(env: &mut JNIEnv, app: &JObject, intent: &JObject) -> Result<(), String> {
    env.call_method(
        app,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[JValue::Object(intent)],
    )
    .map_err(|err| jni_msg(env, err))?;
    Ok(())
}

fn query_activities(env: &mut JNIEnv, keyword: &str) -> Result<Vec<(String, String, String)>, String> {
    let needle = keyword.to_lowercase();
    let app = application(env)?;
    let pm = package_manager(env, &app)?;
    let apps = installed_apps(env, &pm)?;
    let size = env
        .call_method(&apps, "size", "()I", &[])
        .map_err(|err| jni_msg(env, err))?
        .i()
        .map_err(|err| jni_msg(env, err))?;
    let mut hits = Vec::new();
    if size < 0 {
        return Err("package list".into());
    }
    for index in 0..size {
        if let Some(hit) = one_package(env, &pm, &apps, index, &needle)? {
            hits.extend(hit);
        }
    }
    hits.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    hits.truncate(80);
    Ok(hits)
}

fn one_package(
    env: &mut JNIEnv,
    pm: &JObject,
    apps: &JObject,
    index: i32,
    needle: &str,
) -> Result<Option<Vec<(String, String, String)>>, String> {
    let info = env
        .call_method(apps, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))?;
    if info.is_null() {
        return Ok(None);
    }
    let package = field_string(env, &info, "packageName")?;
    let package_j = jstring(env, &package)?;
    let pkg = match env.call_method(
        pm,
        "getPackageInfo",
        "(Ljava/lang/String;I)Landroid/content/pm/PackageInfo;",
        &[JValue::Object(package_j.as_ref()), JValue::Int(1)],
    ) {
        Ok(value) => value.l().map_err(|err| jni_msg(env, err))?,
        Err(err) => {
            let _ = jni_msg(env, err);
            return Ok(None);
        }
    };
    if pkg.is_null() {
        return Ok(None);
    }
    let activities = env
        .get_field(&pkg, "activities", "[Landroid/content/pm/ActivityInfo;")
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))?;
    if activities.is_null() {
        return Ok(None);
    }
    let activities = nsh::jni::objects::JObjectArray::from(activities);
    let count = env
        .get_array_length(&activities)
        .map_err(|err| jni_msg(env, err))?;
    let mut found = Vec::new();
    for slot in 0..count {
        let activity = env
            .get_object_array_element(&activities, slot)
            .map_err(|err| jni_msg(env, err))?;
        if !exported_or_legacy(env, &activity)? {
            continue;
        }
        let class_name = field_string(env, &activity, "name")?;
        let label = activity_label(env, pm, &activity).unwrap_or_else(|_| class_name.clone());
        let hay = format!("{package}\n{class_name}\n{label}").to_lowercase();
        if hay.contains(needle) {
            found.push((package.clone(), class_name, label));
        }
    }
    Ok(Some(found))
}

fn exported_or_legacy(env: &mut JNIEnv, activity: &JObject) -> Result<bool, String> {
    match env.get_field(activity, "exported", "Z") {
        Ok(value) => value.z().map_err(|err| jni_msg(env, err)),
        Err(_) => {
            let _ = env.exception_clear();
            Ok(true)
        }
    }
}

fn activity_label(env: &mut JNIEnv, pm: &JObject, activity: &JObject) -> Result<String, String> {
    let sequence = env
        .call_method(
            activity,
            "loadLabel",
            "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;",
            &[JValue::Object(pm)],
        )
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))?;
    if sequence.is_null() {
        return Err("no label".into());
    }
    let text = call_object(env, &sequence, "toString", "()Ljava/lang/String;", &[])?;
    java_string(env, text)
}

fn installed_apps<'a>(env: &mut JNIEnv<'a>, pm: &JObject<'_>) -> Result<JObject<'a>, String> {
    match list_apps(env, pm, 0x0002_0000) {
        Ok(list) if !list.is_null() => Ok(list),
        _ => list_apps(env, pm, 0),
    }
}

fn list_apps<'a>(env: &mut JNIEnv<'a>, pm: &JObject, flags: i32) -> Result<JObject<'a>, String> {
    call_object(
        env,
        pm,
        "getInstalledApplications",
        "(I)Ljava/util/List;",
        &[JValue::Int(flags)],
    )
}

fn package_manager<'a>(env: &mut JNIEnv<'a>, app: &JObject) -> Result<JObject<'a>, String> {
    let pm = call_object(env, app, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?;
    if pm.is_null() {
        Err("no package manager".into())
    } else {
        Ok(pm)
    }
}

fn application<'a>(env: &mut JNIEnv<'a>) -> Result<JObject<'a>, String> {
    let class = env
        .find_class("android/app/ActivityThread")
        .map_err(|err| jni_msg(env, err))?;
    let app = env
        .call_static_method(class, "currentApplication", "()Landroid/app/Application;", &[])
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))?;
    if app.is_null() {
        Err("no application".into())
    } else {
        Ok(app)
    }
}

fn call_object<'a>(
    env: &mut JNIEnv<'a>,
    obj: &JObject,
    name: &str,
    sig: &str,
    args: &[JValue],
) -> Result<JObject<'a>, String> {
    env.call_method(obj, name, sig, args)
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))
}

fn call_long(env: &mut JNIEnv, obj: &JObject, name: &str, sig: &str) -> Result<i64, String> {
    env.call_method(obj, name, sig, &[])
        .map_err(|err| jni_msg(env, err))?
        .j()
        .map_err(|err| jni_msg(env, err))
}

fn long_field(env: &mut JNIEnv, obj: &JObject, name: &str) -> Result<i64, String> {
    env.get_field(obj, name, "J")
        .map_err(|err| jni_msg(env, err))?
        .j()
        .map_err(|err| jni_msg(env, err))
}

fn field_string(env: &mut JNIEnv, obj: &JObject, name: &str) -> Result<String, String> {
    let value = env
        .get_field(obj, name, "Ljava/lang/String;")
        .map_err(|err| jni_msg(env, err))?
        .l()
        .map_err(|err| jni_msg(env, err))?;
    java_string(env, value)
}

fn java_string(env: &mut JNIEnv, obj: JObject) -> Result<String, String> {
    if obj.is_null() {
        return Err("null string".into());
    }
    let text = JString::from(obj);
    let java = env.get_string(&text).map_err(|err| jni_msg(env, err))?;
    Ok(String::from(java))
}

fn jstring<'a>(env: &mut JNIEnv<'a>, text: &str) -> Result<JString<'a>, String> {
    env.new_string(text).map_err(|err| jni_msg(env, err))
}
