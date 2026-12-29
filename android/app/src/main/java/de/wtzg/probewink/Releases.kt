package de.wtzg.probewink

import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URL

/** The project's newest release on GitHub: module firmware (.bin) and this app (.apk), same version. Blocking: call off the main thread. */
class Release(val version: String, val notes: String, val url: String, val apkUrl: String?) {

    fun download(): Firmware = Firmware.parse(get(url, Firmware.MAX_IMAGE + 1))

    /** Is this release newer than version [other]? */
    fun newerThan(other: String): Boolean {
        fun parts(v: String) = v.split(".").map { it.toIntOrNull() ?: 0 }
        val a = parts(version)
        val b = parts(other)
        for (i in 0 until maxOf(a.size, b.size)) {
            val d = a.getOrElse(i) { 0 } - b.getOrElse(i) { 0 }
            if (d != 0) return d > 0
        }
        return false
    }

    companion object {
        private const val LATEST = "https://api.github.com/repos/dwzg/probe-wink/releases/latest"

        /** Null if nothing is released yet. */
        fun latest(): Release? = try {
            parse(String(get(LATEST, 1 shl 20)))
        } catch (_: java.io.FileNotFoundException) {
            null
        }

        fun parse(json: String): Release? {
            val r = JSONObject(json)
            val assets = r.getJSONArray("assets")
            fun asset(type: String) = (0 until assets.length()).map { assets.getJSONObject(it) }
                .firstOrNull { it.getString("name").endsWith(type) }?.getString("browser_download_url")
            return Release(r.getString("tag_name").removePrefix("v"), r.optString("body").trim(), asset(".bin") ?: return null, asset(".apk"))
        }

        private fun get(url: String, max: Int): ByteArray {
            val c = URL(url).openConnection() as HttpURLConnection
            c.connectTimeout = 15_000
            c.readTimeout = 15_000
            try {
                if (c.responseCode == 404) throw java.io.FileNotFoundException(url)
                if (c.responseCode != 200) throw IOException("GitHub answered ${c.responseCode}")
                return c.inputStream.use { readUpTo(it, max) }
            } finally {
                c.disconnect()
            }
        }

        /** At most [max] bytes, so a huge file does not fill the memory. */
        fun readUpTo(input: InputStream, max: Int): ByteArray {
            val out = ByteArrayOutputStream()
            val buf = ByteArray(65536)
            while (out.size() < max) {
                val n = input.read(buf, 0, minOf(buf.size, max - out.size()))
                if (n < 0) break
                out.write(buf, 0, n)
            }
            return out.toByteArray()
        }
    }
}
