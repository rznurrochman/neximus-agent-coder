/*
 * The Android app's entry (NativeActivity + android_native_app_glue): android_main runs on the glue's thread and
 * hands the android_app and the activity's private files folder to the Rust side (src/android.rs).
 *
 * And the bridge to the app's Kotlin (mobile/android/.../NeximusActivity.kt):
 * - nx_java_call(method, json): calls the static NeximusActivity.call(String, String) from any thread; the answer is a
 *   malloc'ed string the caller frees with nx_java_free;
 * - NeximusActivity.nativeEvent(String) is registered here (RegisterNatives) and hands each event to the Rust side's
 *   nx_java_event.
 */
#include <android_native_app_glue.h>
#include <jni.h>
#include <android/log.h>
#include <stdlib.h>
#include <string.h>

extern void nx_android_main(struct android_app* app, const char* files);
extern void nx_java_event(const char* json);

static JavaVM* g_vm;
static jclass g_class;      /* NeximusActivity, a global reference */
static jmethodID g_call;    /* static String call(String, String) */

static JNIEnv* env_here(void) {
	JNIEnv* env = NULL;
	if ((*g_vm)->GetEnv(g_vm, (void**)&env, JNI_VERSION_1_6) == JNI_OK) {
		return env;
	}
	/* (threads of the Rust side stay attached: they are few and long-lived) */
	if ((*g_vm)->AttachCurrentThread(g_vm, &env, NULL) != JNI_OK) {
		return NULL;
	}
	return env;
}

static void JNICALL native_event(JNIEnv* env, jclass cls, jstring json) {
	(void)cls;
	const char* text = (*env)->GetStringUTFChars(env, json, NULL);
	if (text) {
		nx_java_event(text);
		(*env)->ReleaseStringUTFChars(env, json, text);
	}
}

static void bridge_init(struct android_app* app) {
	g_vm = app->activity->vm;
	JNIEnv* env = env_here();
	if (!env) {
		return;
	}
	jclass cls = (*env)->GetObjectClass(env, app->activity->clazz);
	g_class = (jclass)(*env)->NewGlobalRef(env, cls);
	g_call = (*env)->GetStaticMethodID(env, g_class, "call", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;");
	if (!g_call || (*env)->ExceptionCheck(env)) {
		(*env)->ExceptionDescribe(env);
		(*env)->ExceptionClear(env);
		__android_log_print(ANDROID_LOG_ERROR, "neximus", "bridge: no static call(String, String) on the activity");
	}
	JNINativeMethod natives[] = {{"nativeEvent", "(Ljava/lang/String;)V", (void*)native_event}};
	if ((*env)->RegisterNatives(env, g_class, natives, 1) != 0 || (*env)->ExceptionCheck(env)) {
		(*env)->ExceptionDescribe(env);
		(*env)->ExceptionClear(env);
		__android_log_print(ANDROID_LOG_ERROR, "neximus", "bridge: nativeEvent could not be registered");
	}
}

char* nx_java_call(const char* method, const char* json) {
	if (!g_vm || !g_class || !g_call) {
		return NULL;
	}
	JNIEnv* env = env_here();
	if (!env) {
		return NULL;
	}
	jstring m = (*env)->NewStringUTF(env, method);
	jstring j = (*env)->NewStringUTF(env, json);
	jstring r = (jstring)(*env)->CallStaticObjectMethod(env, g_class, g_call, m, j);
	char* out = NULL;
	if ((*env)->ExceptionCheck(env)) {
		(*env)->ExceptionDescribe(env);
		(*env)->ExceptionClear(env);
	} else if (r) {
		const char* text = (*env)->GetStringUTFChars(env, r, NULL);
		if (text) {
			out = strdup(text);
			(*env)->ReleaseStringUTFChars(env, r, text);
		}
	}
	if (r) (*env)->DeleteLocalRef(env, r);
	(*env)->DeleteLocalRef(env, m);
	(*env)->DeleteLocalRef(env, j);
	return out;
}

void nx_java_free(char* p) {
	free(p);
}

void android_main(struct android_app* app) {
	bridge_init(app);
	nx_android_main(app, app->activity->internalDataPath);
}
