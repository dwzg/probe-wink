package de.wtzg.probewink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Strings exactly as the firmware sends them (wink-app/src/master.rs, ble_phone.rs). */
class ProtocolTest {
    @Test fun states() {
        for (s in Protocol.STATES) assertEquals(Notice.State(s), parseNotice(s))
    }

    @Test fun trailingNulAndWhitespace() {
        assertEquals(Notice.State("idle"), parseNotice("idle\u0000\u0000"))
        assertEquals(Notice.State("idle"), parseNotice(" idle\n"))
    }

    @Test fun errors() {
        assertEquals(Notice.Error("busy"), parseNotice("error: busy"))
        assertEquals(Notice.Error("unknown command"), parseNotice("error: unknown command"))
        assertEquals(Notice.Error("resting", 12), parseNotice("error: resting 12"))
        assertEquals(Notice.Error("resting"), parseNotice("error: resting"))   // older firmware
    }

    @Test fun remoteAndVersion() {
        assertEquals(Notice.Remote("connected"), parseNotice("remote: connected"))
        assertEquals(Notice.Remote("none found"), parseNotice("remote: none found"))
        assertEquals(Notice.Version("0.1.0"), parseNotice("version: 0.1.0"))
    }

    @Test fun driveLock() {
        assertEquals(Notice.DriveLock(true), parseNotice("drivelock: on"))
        assertEquals(Notice.DriveLock(false), parseNotice("drivelock: off"))
        assertEquals("DRIVELOCK ON", Protocol.driveLock(true))
        assertEquals(
            "Refused: the engine is running and the drive lock is on.",
            describeError(Notice.Error("engine running")),
        )
    }

    @Test fun fingerprintMatchesFirmware() {
        // Same vector as wink-core proto::tests::fingerprint_depends_on_the_key_only.
        assertEquals("85f7eb12", Protocol.fingerprint(ByteArray(32) { it.toByte() }))
    }

    @Test fun couplingNotices() {
        assertEquals(Notice.Link(null), parseNotice("link: not coupled"))
        assertEquals(Notice.Link("1a2b3c4d", true), parseNotice("link: coupled 1a2b3c4d rh-ok"))
        assertEquals(Notice.Link("1a2b3c4d", false), parseNotice("link: coupled 1a2b3c4d rh-silent"))
        assertEquals(Notice.Link("1a2b3c4d", null), parseNotice("link: coupled 1a2b3c4d"))
        assertEquals(Notice.SideIs(Side.RH), parseNotice("side: rh"))
        assertEquals(Side.LH, Protocol.sideOf("PWink-L"))
        assertEquals(Side.RH, Protocol.sideOf("ProbeWink RH"))
        assertEquals(null, Protocol.sideOf("PWink"))
        assertTrue(Protocol.isModuleName("PWink-R"))
    }

    @Test fun unknown() {
        assertTrue(parseNotice("hello") is Notice.Unknown)
    }

    @Test fun commandsMatchTheFirmwareGrammar() {
        // command.rs: WINK L|R|B, ALT [n>0], STOP, STATUS, PAIR REMOTE, FORGET REMOTE; at most 32 bytes
        assertEquals(listOf("WINK L", "WINK R", "WINK B", "ALT", "STOP"), Action.entries.map { it.command })
        assertEquals("ALT 10", Protocol.alt(99))
        assertEquals("ALT 1", Protocol.alt(0))
        for (a in Action.entries) assertTrue(a.command.length <= Protocol.MAX_LEN)
    }

    @Test fun restingErrorText() {
        assertEquals(
            "Refused: alternate is locked for another 12 s. Winks still work.",
            describeError(Notice.Error("resting", 12)),
        )
    }

    @Test fun updateNotices() {
        assertEquals(Notice.Build("1a2b3c4d"), parseNotice("build: 1a2b3c4d"))
        assertEquals(Notice.Ota("ready"), parseNotice("ota: ready"))
    }

    private fun firmwareFile(size: Int = 2000): ByteArray {
        val b = ByteArray(size) { (it * 7).toByte() }
        b[0] = 0xE9.toByte()
        b[12] = 5; b[13] = 0
        byteArrayOf(0x32, 0x54, 0xCD.toByte(), 0xAB.toByte()).copyInto(b, 32)
        "0.2.0".toByteArray().copyOf(32).copyInto(b, 48)
        "wink-app".toByteArray().copyOf(32).copyInto(b, 80)
        java.security.MessageDigest.getInstance("SHA-256").digest(b.copyOf(size - 32)).copyInto(b, size - 32)
        return b
    }

    @Test fun firmwareFileParses() {
        val fw = Firmware.parse(firmwareFile())
        assertEquals("0.2.0", fw.version)
        assertEquals("d0d7dee5", fw.build)          // bytes 176..180
        assertEquals(listOf<Byte>(1, 0xD0.toByte(), 7, 0, 0), fw.Transfer(false).begin().toList())
    }

    /** Put the chunks back together, checking size, operation and offset. */
    private fun receive(t: Firmware.Transfer): ByteArray {
        var got = ByteArray(0)
        while (got.size < t.size) {
            val c = t.data(got.size, 512)
            assertTrue(c.size <= 512)
            assertEquals(2, c[0].toInt())
            assertEquals(got.size, le(c, 1))
            got += c.copyOfRange(5, c.size)
        }
        return got
    }

    private fun le(b: ByteArray, at: Int) = (0..3).fold(0) { v, i -> v or ((b[at + i].toInt() and 0xff) shl (8 * i)) }

    @Test fun firmwareChunksCoverTheImage() {
        val fw = Firmware.parse(firmwareFile())
        assertTrue(receive(fw.Transfer(false)).contentEquals(fw.image))
    }

    @Test fun compressedFirmwareUnpacksToTheImage() {
        val fw = Firmware.parse(firmwareFile(50_000))
        val t = fw.Transfer(true)
        val b = t.begin()
        assertEquals(listOf(9, 4, 50_000, t.size), listOf(b.size, b[0].toInt(), le(b, 1), le(b, 5)))
        val inf = java.util.zip.Inflater(true)
        inf.setInput(receive(t))
        val out = ByteArray(60_000)
        assertEquals(50_000, inf.inflate(out))
        assertTrue(inf.finished() && out.copyOf(50_000).contentEquals(fw.image))
    }

    @Test fun wrongOrDamagedFirmwareIsRefused() {
        val good = firmwareFile()
        val bad = listOf(0, 12, 32, 80, 500).map { at -> good.copyOf().also { it[at] = (it[at] + 1).toByte() } }
        for (b in bad + good.copyOf(1999) + ByteArray(10)) assertTrue(runCatching { Firmware.parse(b) }.exceptionOrNull() is IllegalArgumentException)
    }

    /** The image from `scripts/release`, if it was built on this machine. */
    @Test fun realFirmwareParses() {
        val f = java.io.File("../../build").listFiles { f -> f.name.matches(Regex("probe-wink-.*\\.bin")) }?.firstOrNull() ?: return
        assertEquals(f.name.removeSurrounding("probe-wink-", ".bin"), Firmware.parse(f.readBytes()).version)
    }

    @Test fun githubRelease() {
        val r = Release.parse("""{"tag_name":"v0.3.0","body":"Notes\n","assets":[
            {"name":"readme.txt","browser_download_url":"https://x/readme.txt"},
            {"name":"probe-wink-0.3.0.apk","browser_download_url":"https://x/app.apk"},
            {"name":"probe-wink-0.3.0.bin","browser_download_url":"https://x/fw.bin"}]}""")!!
        assertEquals(listOf("0.3.0", "Notes", "https://x/fw.bin", "https://x/app.apk"), listOf(r.version, r.notes, r.url, r.apkUrl))
        assertEquals(listOf(true, true, false, false, false), listOf("0.2.9", "0.2.10", "0.3.0", "0.3.1", "1.0.0").map { r.newerThan(it) })
        assertEquals(null, Release.parse("""{"tag_name":"v1","assets":[]}"""))
    }

    @Test fun statusOfBothModules() {
        assertEquals(Notice.LhInfo("12.6"), parseNotice("lh: 12.6"))
        assertEquals(Notice.LhInfo(null), parseNotice("lh: ?"))
        assertEquals(Notice.RhInfo(true, "12.5", "0.3.0", 97), parseNotice("rh: 12.5 0.3.0 97"))
        assertEquals(Notice.RhInfo(true, null, null, null), parseNotice("rh: ? ? ?"))
        assertEquals(Notice.RhInfo(false), parseNotice("rh: silent"))
        assertEquals(Notice.Boot("headlamp switch"), parseNotice("boot: headlamp switch"))
        assertEquals(Notice.Travel(1200), parseNotice("travel: 1200"))
        assertEquals("TRAVEL 300", Protocol.travel(0))
        assertEquals(Notice.Hold(0), parseNotice("hold: 0"))
        assertEquals("HOLD 0", Protocol.hold(-1))
        assertEquals("HOLD 5000", Protocol.hold(9999))
        assertEquals("12.7", Protocol.batteryVolts("11.8"))
        assertEquals(null, Protocol.batteryVolts("x"))
        assertEquals("TRAVEL 3000", Protocol.travel(9999))
    }

    @Test fun fastUpdateFromVersion030() {
        for (v in listOf("0.3.0", "0.4.1", "0.10.0", "1.0.0")) assertTrue(v, Protocol.fastUpdate(v))
        for (v in listOf("0.2.2", "0.0.9", "", "?", "0.3")) assertTrue(v, !Protocol.fastUpdate(v))
    }
}
