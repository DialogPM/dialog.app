package pm.dialog.chat

import android.app.Activity
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import androidx.credentials.CreateCredentialResponse
import androidx.credentials.CreatePublicKeyCredentialRequest
import androidx.credentials.CreatePublicKeyCredentialResponse
import androidx.credentials.CredentialManager
import androidx.credentials.CredentialManagerCallback
import androidx.credentials.GetCredentialRequest
import androidx.credentials.GetCredentialResponse
import androidx.credentials.GetPublicKeyCredentialOption
import androidx.credentials.PublicKeyCredential
import androidx.credentials.exceptions.CreateCredentialCancellationException
import androidx.credentials.exceptions.CreateCredentialException
import androidx.credentials.exceptions.GetCredentialCancellationException
import androidx.credentials.exceptions.GetCredentialException
import androidx.credentials.exceptions.NoCredentialException
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import org.json.JSONArray
import org.json.JSONObject

/**
 * Passkeys (mobile/lib/services/passkeys.dart, channel "dialog/passkeys"; iOS: Passkeys.swift).
 * Shows the system's dialogs (Credential Manager) and hands over what they return; what the
 * values mean is the core's business (chat-core engine/passkey.rs). Every passkey is asked for a
 * secret of its own (the WebAuthn PRF extension).
 *
 * Binary values go both ways as base64url without padding. Errors: "cancelled" (the user closed
 * the dialog), "none" (no passkey on this phone), "no_prf" (the passkey gives no secret),
 * "failed".
 *
 * The passkeys belong to dialog.pm: get_login_creds in the site's assetlinks.json (site/build.py),
 * for the certificates listed there.
 */
class Passkeys(private val activity: Activity) {
    private companion object {
        const val TAG = "Passkeys"
        const val TIMEOUT_MS = 300_000
        const val ES256 = -7
    }

    fun handle(call: MethodCall, result: MethodChannel.Result) {
        try {
            when (call.method) {
                "available" -> result.success(available())
                "create" -> create(call, result)
                "get" -> get(call, result)
                else -> result.notImplemented()
            }
        } catch (e: Exception) {
            fail(result, "failed", e)
        }
    }

    /** Passkeys need Android 9; before Android 14 they come from Google Play services. Whether
     *  the chosen provider knows PRF shows only once it answers ("no_prf"). */
    private fun available(): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
            activity.packageManager.hasSystemFeature(PackageManager.FEATURE_CREDENTIALS)
        ) {
            return true
        }
        return KeepAliveService.googleServices(activity)
    }

    private fun arg(call: MethodCall, name: String): String = requireNotNull(call.argument<String>(name)) { "missing $name" }

    private fun prf(call: MethodCall): JSONObject =
        JSONObject().put("prf", JSONObject().put("eval", JSONObject().put("first", arg(call, "prf_salt"))))

    /** The secret in an answer's `clientExtensionResults`, or null. */
    private fun secret(answer: JSONObject): String? =
        prfResults(answer)?.optJSONObject("results")?.optString("first")?.takeIf { it.isNotEmpty() }

    private fun prfResults(answer: JSONObject): JSONObject? = answer.optJSONObject("clientExtensionResults")?.optJSONObject("prf")

    private fun create(call: MethodCall, result: MethodChannel.Result) {
        val name = arg(call, "user_name")
        val json = JSONObject()
            .put("rp", JSONObject().put("id", arg(call, "rp_id")).put("name", arg(call, "rp_name")))
            .put("user", JSONObject().put("id", arg(call, "user_id")).put("name", name).put("displayName", name))
            .put("challenge", arg(call, "challenge"))
            .put("pubKeyCredParams", JSONArray().put(JSONObject().put("type", "public-key").put("alg", ES256)))
            .put("timeout", TIMEOUT_MS)
            .put("attestation", "none")
            .put(
                "authenticatorSelection",
                JSONObject()
                    .put("authenticatorAttachment", "platform")
                    .put("residentKey", "required")
                    .put("requireResidentKey", true)
                    .put("userVerification", "required"),
            )
            .put("extensions", prf(call))
        CredentialManager.create(activity).createCredentialAsync(
            activity,
            CreatePublicKeyCredentialRequest(json.toString()),
            null,
            activity.mainExecutor(),
            object : CredentialManagerCallback<CreateCredentialResponse, CreateCredentialException> {
                override fun onResult(response: CreateCredentialResponse) = answer(result) {
                    val a = JSONObject((response as CreatePublicKeyCredentialResponse).registrationResponseJson)
                    val secret = secret(a)
                    if (secret == null && prfResults(a)?.optBoolean("enabled") != true) return@answer null
                    val out = mutableMapOf(
                        "credential_id" to a.getString("rawId"),
                        "attestation_object" to a.getJSONObject("response").getString("attestationObject"),
                    )
                    // Many providers only say here that they can: Dart then asks the new passkey
                    // for its secret with a second dialog.
                    if (secret != null) out["prf_output"] = secret
                    out
                }

                override fun onError(e: CreateCredentialException) =
                    fail(result, if (e is CreateCredentialCancellationException) "cancelled" else "failed", e)
            },
        )
    }

    private fun get(call: MethodCall, result: MethodChannel.Result) {
        val json = JSONObject()
            .put("rpId", arg(call, "rp_id"))
            .put("challenge", arg(call, "challenge"))
            .put("timeout", TIMEOUT_MS)
            .put("userVerification", "required")
            .put("extensions", prf(call))
        call.argument<String>("credential_id")?.let {
            json.put("allowCredentials", JSONArray().put(JSONObject().put("type", "public-key").put("id", it)))
        }
        CredentialManager.create(activity).getCredentialAsync(
            activity,
            GetCredentialRequest(listOf(GetPublicKeyCredentialOption(json.toString()))),
            null,
            activity.mainExecutor(),
            object : CredentialManagerCallback<GetCredentialResponse, GetCredentialException> {
                override fun onResult(response: GetCredentialResponse) = answer(result) {
                    val a = JSONObject((response.credential as PublicKeyCredential).authenticationResponseJson)
                    val r = a.getJSONObject("response")
                    secret(a)?.let {
                        mapOf(
                            "credential_id" to a.getString("rawId"),
                            "authenticator_data" to r.getString("authenticatorData"),
                            "client_data_json" to r.getString("clientDataJSON"),
                            "signature" to r.getString("signature"),
                            "prf_output" to it,
                        )
                    }
                }

                override fun onError(e: GetCredentialException) = fail(
                    result,
                    when (e) {
                        is GetCredentialCancellationException -> "cancelled"
                        is NoCredentialException -> "none"
                        else -> "failed"
                    },
                    e,
                )
            },
        )
    }

    /** Sends what [read] finds in the provider's answer; null: the passkey has no PRF. */
    private inline fun answer(result: MethodChannel.Result, read: () -> Map<String, String>?) {
        val out = try {
            read()
        } catch (e: Exception) {
            return fail(result, "failed", e)
        }
        if (out == null) result.error("no_prf", "the passkey has no PRF support", null) else result.success(out)
    }

    private fun fail(result: MethodChannel.Result, code: String, e: Exception) {
        // The type only: messages of a JSON error may quote the answer, which holds the secret.
        Log.w(TAG, "$code: ${e.javaClass.simpleName}")
        result.error(code, e.javaClass.simpleName, null)
    }
}

private fun Activity.mainExecutor() = androidx.core.content.ContextCompat.getMainExecutor(this)
