package de.wtzg.probewink

import java.security.MessageDigest

/**
 * A module firmware image: the plain ESP-IDF app image from a GitHub release. It names its
 * chip, project and version itself and ends with its own SHA-256 (offsets: wink-core
 * `fwimage.rs`), so a wrong or damaged file is caught before it is sent.
 */
class Firmware private constructor(val image: ByteArray, val version: String, val build: String) {

    companion object {
        private const val CHIP_ESP32C3 = 5
        const val MAX_IMAGE = 0x1E0000          // partitions.csv: ota_0 / ota_1

        /** Throws IllegalArgumentException with a message for the user. */
        fun parse(b: ByteArray): Firmware {
            require(b.size > 240 && b[0] == 0xE9.toByte() && le(b, 32, 4) == 0xABCD5432.toInt() && text(b, 80) == "wink-app") {
                "This is not a ProbeWink firmware."
            }
            require(le(b, 12, 2) == CHIP_ESP32C3) { "This firmware is for a different chip." }
            require(b.size <= MAX_IMAGE) { "The firmware is too large." }
            val md = MessageDigest.getInstance("SHA-256")
            md.update(b, 0, b.size - 32)
            require(md.digest().contentEquals(b.copyOfRange(b.size - 32, b.size))) { "The firmware file is damaged." }
            return Firmware(b, text(b, 48), b.copyOfRange(176, 180).joinToString("") { "%02x".format(it) })
        }

        private fun le(b: ByteArray, at: Int, n: Int): Int = (0 until n).fold(0) { v, i -> v or ((b[at + i].toInt() and 0xff) shl (8 * i)) }
        private fun text(b: ByteArray, at: Int) = String(b, at, 32, Charsets.US_ASCII).substringBefore('\u0000')
        private fun u32(op: Int, v: Int) = ByteArray(5) { if (it == 0) op.toByte() else (v ushr (8 * (it - 1))).toByte() }
    }

    /** Raw deflate of the image, about 40 % smaller. */
    private val deflated by lazy {
        val d = java.util.zip.Deflater(9, true)
        d.setInput(image)
        d.finish()
        val out = java.io.ByteArrayOutputStream()
        val buf = ByteArray(65536)
        while (!d.finished()) out.write(buf, 0, d.deflate(buf))
        d.end()
        out.toByteArray()
    }

    /** What goes over the air: writes to the update characteristic, first byte = operation (firmware `ota.rs`). */
    inner class Transfer(private val compressed: Boolean) {
        private val bytes = if (compressed) deflated else image
        val size get() = bytes.size
        fun begin() = if (compressed) u32(4, image.size) + u32(0, size).drop(1) else u32(1, size)
        fun data(offset: Int, maxWrite: Int) = u32(2, offset) + bytes.copyOfRange(offset, minOf(offset + maxWrite - 5, size))
        fun end() = byteArrayOf(3)
    }
}
