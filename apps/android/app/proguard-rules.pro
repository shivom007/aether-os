# Keep Aether-OS JNI bridge classes, SAF DocumentsProvider, and Gson DTO models intact under R8 shrinking/obfuscation.
-keep class com.aetheros.nativebridge.** { *; }
-keepclassmembers class com.aetheros.nativebridge.** { *; }
-keep class com.aetheros.provider.** { *; }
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
-keep,allowobfuscation,allowshrinking class com.google.gson.reflect.TypeToken
-keep,allowobfuscation,allowshrinking class * extends com.google.gson.reflect.TypeToken

# Keep RoomDatabase generated *_Impl classes and no-arg constructors under R8 full mode (WorkManager WorkDatabase_Impl).
-keep class * extends androidx.room.RoomDatabase {
    public <init>();
}
-keep class androidx.work.impl.WorkDatabase { *; }
-keep class androidx.work.impl.WorkDatabase_Impl { *; }
-keep class * extends androidx.work.ListenableWorker {
    public <init>(android.content.Context, androidx.work.WorkerParameters, ...);
}
-keep class * extends androidx.work.InputMerger {
    public <init>();
}

# Keep portrait QR scanner activity & ZXing scanner internals intact under R8 full mode.
-keep class com.aetheros.ui.PortraitCaptureActivity { *; }
-keep class com.journeyapps.barcodescanner.** { *; }
-keep class com.google.zxing.** { *; }

-dontwarn okhttp3.**
-dontwarn okio.**
