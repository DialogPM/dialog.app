package pm.dialog.chat

import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * One file of a direct transfer on this side: seals or opens its records in order and keeps the
 * fingerprint of everything before [position]. The format, and why it is there, are those of the
 * desktop app (crates/chat-core/src/transfer_crypto.rs): a record is
 * `nonce (12) || AES-256-GCM(file bytes) || tag (16)`, at most [RECORD] bytes, and what is
 * authenticated with it says where it belongs (the transfer, the file's index, the offset of
 * its first byte). mobile/tool/TransferCipherCheck.java holds this to the same known record as
 * the Rust side.
 */
class TransferCipher(key: ByteArray, transferId: String, private val index: Int) {
    companion object {
        const val RECORD = 65_536
        private const val NONCE = 12
        private const val TAG = 16
        const val OVERHEAD = NONCE + TAG
        const val PLAIN = RECORD - OVERHEAD
        private val LABEL = "dialog-file-transfer-v1".toByteArray(Charsets.US_ASCII)
        private val random = SecureRandom()
    }

    init {
        require(key.size == 32) { "a transfer key is 32 bytes" }
    }

    private val key = SecretKeySpec(key, "AES")
    private val transfer = transferId.toByteArray(Charsets.UTF_8)
    private var digest = MessageDigest.getInstance("SHA-256")

    /** Bytes of the file gone through so far. */
    var position = 0L
        private set

    /** Fingerprint (hex) of the file up to [position]. */
    fun fingerprint(): String = (digest.clone() as MessageDigest).digest().joinToString("") { "%02x".format(it) }

    /** Takes in bytes that are already on this side (the part before a continued transfer). */
    fun absorb(plain: ByteArray, offset: Int = 0, length: Int = plain.size) {
        digest.update(plain, offset, length)
        position += length
    }

    /** Starts the file over. */
    fun reset() {
        digest = MessageDigest.getInstance("SHA-256")
        position = 0
    }

    private fun aad(): ByteArray {
        val out = java.io.ByteArrayOutputStream(LABEL.size + transfer.size + 13)
        out.write(LABEL)
        out.write(0)
        out.write(transfer)
        out.write(java.nio.ByteBuffer.allocate(12).putInt(index).putLong(position).array())
        return out.toByteArray()
    }

    private fun cipher(mode: Int, nonce: ByteArray, offset: Int = 0): Cipher =
        Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(mode, key, GCMParameterSpec(TAG * 8, nonce, offset, NONCE))
            updateAAD(aad())
        }

    /** Seals the next [length] bytes of the file as records. */
    fun seal(plain: ByteArray, length: Int = plain.size): ByteArray {
        val out = ByteArray(length + OVERHEAD * ((length + PLAIN - 1) / PLAIN))
        var from = 0
        var to = 0
        val nonce = ByteArray(NONCE)
        while (from < length) {
            val n = minOf(PLAIN, length - from)
            random.nextBytes(nonce)
            to += sealWith(nonce, plain, from, n, out, to)
            from += n
        }
        return out
    }

    /** One record under a given nonce (a fresh random one, except in the known-answer test). */
    fun sealWith(nonce: ByteArray, plain: ByteArray, from: Int, n: Int, out: ByteArray, to: Int): Int {
        System.arraycopy(nonce, 0, out, to, NONCE)
        val written = cipher(Cipher.ENCRYPT_MODE, nonce).doFinal(plain, from, n, out, to + NONCE)
        absorb(plain, from, n)
        return NONCE + written
    }

    /**
     * Opens whole records that follow each other (only the last may be short). Null, changing
     * nothing, when one of them is not the next record of this file under this key.
     */
    fun open(sealed: ByteArray): ByteArray? {
        val before = digest.clone() as MessageDigest
        val start = position
        val out = ByteArray(maxOf(0, sealed.size - OVERHEAD * ((sealed.size + RECORD - 1) / RECORD)))
        var from = 0
        var to = 0
        try {
            while (from < sealed.size) {
                val n = minOf(RECORD, sealed.size - from)
                if (n <= OVERHEAD) throw IllegalArgumentException("empty record")
                val written = cipher(Cipher.DECRYPT_MODE, sealed, from).doFinal(sealed, from + NONCE, n - NONCE, out, to)
                absorb(out, to, written)
                to += written
                from += n
            }
        } catch (_: Exception) {
            digest = before
            position = start
            return null
        }
        return out
    }
}
