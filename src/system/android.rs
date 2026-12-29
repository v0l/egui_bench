use super::System;
use jni::objects::{JObject, JValue};
use jni::{JNIEnv, JavaVM};
use std::sync::Arc;

const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

pub struct Android;

pub fn attach(ctx: &egui::Context) {
    super::bridge(ctx, Arc::new(Android));
}

fn with_env<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> Result<T, String>) -> Result<T, String> {
    let ctx = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let context = unsafe { JObject::from_raw(ctx.context().cast()) };
    env.with_local_frame(16, |env| {
        let out = f(env, &context);
        if env.exception_check()? {
            env.exception_describe()?;
            env.exception_clear()?;
        }
        Ok::<_, jni::errors::Error>(out)
    })
    .map_err(|e| e.to_string())?
}

fn view(env: &mut JNIEnv, context: &JObject, url: &str) -> jni::errors::Result<()> {
    let url = env.new_string(url)?;
    let uri = env
        .call_static_method(
            "android/net/Uri",
            "parse",
            "(Ljava/lang/String;)Landroid/net/Uri;",
            &[JValue::Object(&url)],
        )?
        .l()?;
    let action = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;Landroid/net/Uri;)V",
        &[JValue::Object(&action), JValue::Object(&uri)],
    )?;
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
    )?;
    env.call_method(
        context,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[JValue::Object(&intent)],
    )?;
    Ok(())
}

impl System for Android {
    fn copy(&self, text: &str) -> Result<(), String> {
        with_env(|_, _| android_clipboard::set_text(text.into()).map_err(|e| e.to_string()))
    }

    fn paste(&self) -> Result<Option<String>, String> {
        with_env(|_, _| match android_clipboard::get_text() {
            Ok(text) => Ok(Some(text)),
            Err(android_clipboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(e.to_string()),
        })
    }

    fn open(&self, url: &str) -> Result<(), String> {
        with_env(|env, context| view(env, context, url).map_err(|e| e.to_string()))
    }
}
