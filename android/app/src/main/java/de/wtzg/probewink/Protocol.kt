package de.wtzg.probewink

import java.util.UUID

/**
 * The module's phone interface, as implemented in firmware/wink-app/src/ble_phone.rs
 * and firmware/wink-core/src/command.rs. Keep the two in sync.
 *
 * - Command characteristic: write (with response), ASCII text, at most 32 bytes.
 * - State characteristic: read + notify, ASCII text: a state word, or
 *   `error: <reason>` (`error: resting <s>`), `remote: <status>`, `version: <x.y.z>`,
 *   `lh: <V>`, `rh: <V> <version> <link %>` (`?` = unknown) or `rh: silent`, `travel: <ms>`, `hold: <ms>`, `boot: <reason>`,
 *   `build: <8 hex>`, `ota: ready|done`, `drivelock: on|off`, `side: lh|rh`, `link: coupled <fp> [rh-ok|rh-silent]` / `link: not coupled`.
 * - Key characteristic: write 32 bytes to couple (both modules get the same key).
 * - Update characteristic: firmware update, see [Firmware] and firmware/wink-app/src/ota.rs.
 * All need an encrypted link from a paired phone. New phones can pair for 5 minutes after the
 * modules start or the headlamp switch changes.
 */
object Protocol {
    val SERVICE: UUID = UUID.fromString("7a1e0001-5c0b-4e57-9b1a-70726f626577")
    val COMMAND: UUID = UUID.fromString("7a1e0002-5c0b-4e57-9b1a-70726f626577")
    val STATE: UUID = UUID.fromString("7a1e0003-5c0b-4e57-9b1a-70726f626577")
    val KEY: UUID = UUID.fromString("7a1e0004-5c0b-4e57-9b1a-70726f626577")
    val UPDATE: UUID = UUID.fromString("7a1e0005-5c0b-4e57-9b1a-70726f626577")
    val CCCD: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")

    /** Advertised names (`PWink-L`, `PWink-R`) and GAP names (`ProbeWink LH`/`RH`); older firmware: `PWink`. */
    fun isModuleName(name: String?) = name != null && (name.startsWith("PWink") || name.startsWith("ProbeWink"))

    /** Side from a module name, if the name tells. */
    fun sideOf(name: String?): Side? = when {
        name == null -> null
        name.endsWith("-L") || name.endsWith(" LH") -> Side.LH
        name.endsWith("-R") || name.endsWith(" RH") -> Side.RH
        else -> null
    }

    const val KEY_LEN = 32

    /** Same as wink-core `proto::fingerprint`: HMAC-SHA256(key, "probe-wink fingerprint")[0..4], hex. */
    fun fingerprint(key: ByteArray): String {
        val mac = javax.crypto.Mac.getInstance("HmacSHA256")
        mac.init(javax.crypto.spec.SecretKeySpec(key, "HmacSHA256"))
        return mac.doFinal("probe-wink fingerprint".toByteArray()).take(4).joinToString("") { "%02x".format(it) }
    }

    const val MAX_LEN = 32
    const val ALT_MAX_S = 10       // config.rs: alt_max_s
    const val ALT_DEFAULT_S = 8    // config.rs: alt_default_s
    const val REST_S = 20          // config.rs: rest after an alternation

    val STATES = listOf("asleep", "idle", "wink", "alternating", "resting", "overvoltage", "undervoltage")

    fun alt(seconds: Int) = "ALT ${seconds.coerceIn(1, ALT_MAX_S)}"

    /** Lamp travel times the module accepts, ms (config.rs: TRAVEL_RANGE_MS). */
    const val TRAVEL_MIN = 300
    const val TRAVEL_MAX = 3000

    fun travel(ms: Int) = "TRAVEL ${ms.coerceIn(TRAVEL_MIN, TRAVEL_MAX)}"

    /** Pause at the far end of a wink, ms (config.rs: HOLD_RANGE_MS). */
    const val HOLD_MAX = 5000

    fun hold(ms: Int) = "HOLD ${ms.coerceIn(0, HOLD_MAX)}"

    /**
     * The modules measure behind their reverse-polarity diode. This is roughly what it drops
     * (12.7 V at the input read as 11.8 V), so that the app shows the battery voltage.
     */
    private const val DIODE_DROP_V = 0.9

    fun batteryVolts(rail: String): String? = rail.toDoubleOrNull()?.let { "%.1f".format(java.util.Locale.ROOT, it + DIODE_DROP_V) }

    /**
     * Firmware 0.3.0 and later takes compressed images and writes without an answer. Asked by
     * version: the characteristic's properties may come from Android's cache of older firmware.
     */
    fun fastUpdate(version: String): Boolean {
        val v = version.split(".").map { it.toIntOrNull() ?: return false }
        return v.size == 3 && (v[0] > 0 || v[1] >= 3)
    }

    fun driveLock(on: Boolean) = if (on) "DRIVELOCK ON" else "DRIVELOCK OFF"
}

enum class Side { LH, RH }

/** What a button, widget or tile can ask for. `ALTERNATE` uses the length set in the app. */
enum class Action(val command: String, val label: String, val short: String) {
    WINK_LH("WINK L", "Wink LH", "LH"),
    WINK_RH("WINK R", "Wink RH", "RH"),
    WINK_BOTH("WINK B", "Wink both", "Both"),
    ALTERNATE("ALT", "Alternate", "Alt"),
    STOP("STOP", "Stop", "Stop");

    companion object {
        fun fromName(name: String?): Action? = entries.firstOrNull { it.name == name }
    }
}

/** One value read from or notified on the state characteristic. */
sealed interface Notice {
    data class State(val state: String) : Notice
    data class Error(val reason: String, val restingSeconds: Int? = null) : Notice
    data class Remote(val status: String) : Notice
    data class Version(val version: String) : Notice
    /** First 4 bytes of the running image's ELF SHA-256, hex. */
    data class Build(val build: String) : Notice
    /** Firmware update: `ready` (send the image) or `done` (restarting into it). */
    data class Ota(val status: String) : Notice
    /** Voltage behind the input diode of the LH module; null = unknown. */
    data class LhInfo(val volts: String?) : Notice
    /** The RH module as the LH module sees it. Null = unknown (its firmware is older than 0.3.0, or just started). */
    data class RhInfo(val reachable: Boolean, val volts: String? = null, val version: String? = null, val linkPercent: Int? = null) : Notice
    data class Travel(val ms: Int) : Notice
    data class Hold(val ms: Int) : Notice
    /** Why the module last started. */
    data class Boot(val reason: String) : Notice
    data class DriveLock(val on: Boolean) : Notice
    data class SideIs(val side: Side) : Notice
    /** `fingerprint` null = not coupled; `rhSeen` only from the LH module. */
    data class Link(val fingerprint: String?, val rhSeen: Boolean? = null) : Notice
    data class Unknown(val text: String) : Notice
}

private fun String.known() = takeIf { it != "?" }

private val RESTING = Regex("""^resting (\d+)$""")

fun parseNotice(raw: ByteArray): Notice = parseNotice(String(raw, Charsets.US_ASCII))

fun parseNotice(raw: String): Notice {
    val t = raw.trim { it.isWhitespace() || it == '\u0000' }
    return when {
        t.startsWith("error:") -> {
            val reason = t.removePrefix("error:").trim()
            val m = RESTING.find(reason)
            if (m != null) Notice.Error("resting", m.groupValues[1].toInt()) else Notice.Error(reason)
        }
        t.startsWith("remote:") -> Notice.Remote(t.removePrefix("remote:").trim())
        t.startsWith("version:") -> Notice.Version(t.removePrefix("version:").trim())
        t.startsWith("build:") -> Notice.Build(t.removePrefix("build:").trim())
        t.startsWith("ota:") -> Notice.Ota(t.removePrefix("ota:").trim())
        t.startsWith("lh:") -> Notice.LhInfo(t.removePrefix("lh:").trim().known())
        t == "rh: silent" -> Notice.RhInfo(false)
        t.startsWith("rh:") -> {
            val p = t.removePrefix("rh:").trim().split(" ")
            Notice.RhInfo(true, p.getOrNull(0)?.known(), p.getOrNull(1)?.known(), p.getOrNull(2)?.toIntOrNull())
        }
        t.startsWith("travel:") -> t.removePrefix("travel:").trim().toIntOrNull()?.let { Notice.Travel(it) } ?: Notice.Unknown(t)
        t.startsWith("hold:") -> t.removePrefix("hold:").trim().toIntOrNull()?.let { Notice.Hold(it) } ?: Notice.Unknown(t)
        t.startsWith("boot:") -> Notice.Boot(t.removePrefix("boot:").trim())
        t == "drivelock: on" -> Notice.DriveLock(true)
        t == "drivelock: off" -> Notice.DriveLock(false)
        t == "side: lh" -> Notice.SideIs(Side.LH)
        t == "side: rh" -> Notice.SideIs(Side.RH)
        t == "link: not coupled" -> Notice.Link(null)
        t.startsWith("link: coupled ") -> {
            val parts = t.removePrefix("link: coupled ").split(" ")
            Notice.Link(parts[0], when (parts.getOrNull(1)) { "rh-ok" -> true; "rh-silent" -> false; else -> null })
        }
        t in Protocol.STATES -> Notice.State(t)
        else -> Notice.Unknown(t)
    }
}

/** Short human text for a state word. */
fun describeState(state: String?): String = when (state) {
    null -> "No state yet."
    "asleep" -> "Module asleep. It wakes when a headlamp line changes (switch the headlamps)."
    "idle" -> "Ready."
    "wink" -> "Winking. Only Stop is accepted."
    "alternating" -> "Alternating. Only Stop is accepted."
    "resting" -> "Resting after alternating. Winks work; alternate unlocks after ${Protocol.REST_S} s."
    "overvoltage" -> "Supply too high on a module. Refused until it recovers."
    "undervoltage" -> "Supply too low for the relay to pull in (10-11.9 V, higher when hot). Refused until it recovers."
    else -> state
}

/** Short human text for a refusal. */
fun describeError(e: Notice.Error): String = when (e.reason) {
    "busy" -> "Refused: a wink or alternation is running. Only Stop works now."
    "resting" -> e.restingSeconds?.let { "Refused: alternate is locked for another $it s. Winks still work." }
        ?: "Refused: alternate is locked after each run. Winks still work."
    "overvoltage" -> "Refused: supply voltage too high."
    "undervoltage" -> "Refused: supply voltage too low."
    "engine running" -> "Refused: the engine is running and the drive lock is on."
    "not coupled" -> "Refused: the modules are not coupled yet. Couple them in Settings."
    "rh silent" -> "Refused: the RH module does not answer. Flick the headlamp switch to wake both; if that does not help, check its fuse and plug."
    "updating" -> "Refused: a firmware update is running."
    "use the LH module" -> "This is the RH module. Commands go to the LH module."
    else -> "Refused: ${e.reason}."
}
