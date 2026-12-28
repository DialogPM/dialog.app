# KeepAliveService.googleServices asks, by name, whether the phone has Google services. With the
# class or its two methods renamed the question fails, the phone is taken for one without them,
# and the app registers no push token.
-keep class com.google.android.gms.common.GoogleApiAvailabilityLight {
    public static com.google.android.gms.common.GoogleApiAvailabilityLight getInstance();
    public int isGooglePlayServicesAvailable(android.content.Context);
}

# Passkeys.kt: androidx.credentials finds its Google Play services provider by class name.
-if class androidx.credentials.CredentialManager
-keep class androidx.credentials.playservices.** {
    *;
}
