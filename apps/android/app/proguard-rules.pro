# Keep Aether-OS JNI bridge classes and Gson DTO models intact under R8 shrinking/obfuscation.
-keep class com.aetheros.nativebridge.** { *; }
-keepclassmembers class com.aetheros.nativebridge.** { *; }
-keepattributes Signature,*Annotation*,EnclosingMethod,InnerClasses

# Keep AndroidX Biometric & WorkManager workers invoked via reflection.
-keep class com.aetheros.sync.** { *; }
-keepclassmembers class * extends androidx.work.CoroutineWorker {
    public <init>(android.content.Context, androidx.work.WorkerParameters, ...);
}

# Gson & Retrofit type token preservation.
-keepclassmembers,allowobfuscation class * {
    @com.google.gson.annotations.SerializedName <fields>;
}
-dontwarn okhttp3.**
-dontwarn okio.**
