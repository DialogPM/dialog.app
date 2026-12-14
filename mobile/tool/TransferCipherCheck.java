// Holds the phone's record cipher for direct file transfers (TransferCipher.kt) to the format of
// the desktop's (crates/chat-core/src/transfer_crypto.rs, test `known_answer`). The Android
// project has no unit tests of its own, so this runs against the compiled class:
//
//   cd mobile/android && ./gradlew :app:compileReleaseKotlin
//   java -cp "../build/app/tmp/kotlin-classes/release:$(find ~/.gradle -name 'kotlin-stdlib-2*.jar' | head -1)" ../tool/TransferCipherCheck.java

import java.security.MessageDigest;
import java.util.Arrays;
import pm.dialog.chat.TransferCipher;

public class TransferCipherCheck {
    static final String ID = "ee866c10-dc2d-4b84-bb56-8e6599eab4d5";
    static final String KNOWN = "070707070707070707070707670fca300023f790afef76e3f47180e9c032fe15ed8524452e47e203738a86c0f14e147e982a";

    static String hex(byte[] b) {
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x));
        return s.toString();
    }

    static byte[] unhex(String s) {
        byte[] out = new byte[s.length() / 2];
        for (int i = 0; i < out.length; i++) out[i] = (byte) Integer.parseInt(s.substring(2 * i, 2 * i + 2), 16);
        return out;
    }

    static String sha(byte[] b) throws Exception {
        return hex(MessageDigest.getInstance("SHA-256").digest(b));
    }

    static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
    }

    public static void main(String[] args) throws Exception {
        byte[] key = new byte[32];
        for (int i = 0; i < 32; i++) key[i] = (byte) i;
        byte[] nonce = new byte[12];
        Arrays.fill(nonce, (byte) 7);
        byte[] plain = "hello, direct transfer".getBytes();

        // The record the desktop makes, byte for byte, and its fingerprint.
        TransferCipher tx = new TransferCipher(key, ID, 3);
        tx.absorb("before".getBytes(), 0, 6);
        byte[] out = new byte[plain.length + TransferCipher.OVERHEAD];
        check(tx.sealWith(nonce, plain, 0, plain.length, out, 0) == out.length, "record length");
        check(hex(out).equals(KNOWN), "known record: " + hex(out));
        check(tx.fingerprint().equals(sha("beforehello, direct transfer".getBytes())), "fingerprint");
        TransferCipher rx = new TransferCipher(key, ID, 3);
        rx.absorb("before".getBytes(), 0, 6);
        check(Arrays.equals(rx.open(unhex(KNOWN)), plain), "opens the desktop's record");

        // Files of sizes around a record go through whole.
        int p = TransferCipher.PLAIN;
        for (int size : new int[] {0, 1, p - 1, p, p + 1, 3 * p + 17}) {
            byte[] file = new byte[size];
            for (int i = 0; i < size; i++) file[i] = (byte) (i * 31 + (i >> 9));
            TransferCipher a = new TransferCipher(key, ID, 2), b = new TransferCipher(key, ID, 2);
            byte[] sealed = a.seal(file, size);
            check(sealed.length == size + TransferCipher.OVERHEAD * ((size + p - 1) / p), "sealed length " + size);
            check(Arrays.equals(b.open(sealed), file), "round trip " + size);
            check(b.getPosition() == size && b.fingerprint().equals(sha(file)) && a.fingerprint().equals(sha(file)), "fingerprint " + size);
        }

        // A record is only good in its place.
        byte[] two = new byte[2 * p];
        byte[] sealed = new TransferCipher(key, ID, 1).seal(two, two.length);
        byte[] first = Arrays.copyOfRange(sealed, 0, TransferCipher.RECORD), second = Arrays.copyOfRange(sealed, TransferCipher.RECORD, sealed.length);
        TransferCipher r = new TransferCipher(key, ID, 1);
        check(r.open(second) == null && r.getPosition() == 0, "out of order");
        check(r.open(first) != null, "in order");
        String at = r.fingerprint();
        check(r.open(first) == null && r.fingerprint().equals(at) && r.getPosition() == p, "a record twice");
        check(r.open(second) != null, "the next one");
        check(new TransferCipher(key, ID, 0).open(first) == null, "another file");
        check(new TransferCipher(key, "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d", 1).open(first) == null, "another transfer");
        byte[] other = new byte[32];
        check(new TransferCipher(other, ID, 1).open(first) == null, "another key");
        byte[] bad = first.clone();
        bad[100] ^= 1;
        check(new TransferCipher(key, ID, 1).open(bad) == null, "a changed byte");
        check(new TransferCipher(key, ID, 1).open(Arrays.copyOf(first, TransferCipher.RECORD - 1)) == null, "a cut record");
        check(new TransferCipher(key, ID, 1).open(Arrays.copyOf(first, TransferCipher.OVERHEAD)) == null, "an empty record");
        System.out.println("TransferCipher: ok");
    }
}
