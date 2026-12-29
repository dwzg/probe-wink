package de.wtzg.probewink

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/**
 * Sends a firmware file to one module and checks that the module comes back running it.
 * The new firmware only stays if this phone reaches it after the restart: the STATUS that
 * WinkLink sends on connecting confirms it. Otherwise the module returns to the old one.
 * Runs on the main thread.
 */
class Updater(private val context: Context, private val fw: Firmware, private val ui: Ui) {

    interface Ui {
        fun onProgress(result: Coupler.Result, detail: String)
    }

    private val main = Handler(Looper.getMainLooper())
    private var link: WinkLink? = null
    private var over = false
    private var transfer = fw.Transfer(compressed = false)
    private var writes = 0
    private var fast = false
    private var startedAt = 0L
    private val silence = Runnable { finish(Coupler.Result.FAILED, "The module stopped answering. It keeps its current firmware.") }

    fun start(address: String) {
        ui.onProgress(Coupler.Result.RUNNING, "Connecting…")
        var begun = false
        var sent = false
        val l = WinkLink(context, object : WinkLink.Events {
            override fun onLink(link: Link, problem: String?) {
                if (link == Link.CONNECTED && !over) watch()
                if (link == Link.DISCONNECTED && !over && !sent) finish(Coupler.Result.FAILED, problem ?: "Connection lost. The module keeps its current firmware.")
            }

            override fun onNotice(notice: Notice) {
                if (over) return
                when {
                    // STATUS sends the version before the build.
                    notice is Notice.Version && !begun -> {
                        fast = Protocol.fastUpdate(notice.version)
                        Store.setVersion(address, notice.version)
                    }
                    notice is Notice.Build && !begun -> {
                        if (notice.build == fw.build) return finish(Coupler.Result.OK, "Already runs ${fw.version} (${fw.build})")
                        begun = true
                        this@Updater.link?.fast()
                        watch()
                        begin(compressed = fast)
                    }
                    notice is Notice.Ota && notice.status == "ready" -> send(0)
                    notice is Notice.Ota && notice.status == "done" -> {
                        sent = true
                        main.removeCallbacks(silence)
                        this@Updater.link?.close()
                        verify(address)
                    }
                    // Unpacking needs memory the module may not have: send it plain.
                    notice is Notice.Error && notice.reason == "no memory" -> begin(compressed = false)
                    notice is Notice.Error && begun -> finish(Coupler.Result.FAILED, describeError(notice))
                }
            }
        })
        link = l
        l.connect(address)
        l.whenReady { if (!l.canUpdate) finish(Coupler.Result.FAILED, "This module's firmware can't update over Bluetooth yet. Flash it once over USB.") }
    }

    fun cancel() {
        over = true
        main.removeCallbacksAndMessages(null)
        link?.close()
        link = null
    }

    private fun begin(compressed: Boolean) {
        transfer = fw.Transfer(compressed)
        startedAt = SystemClock.elapsedRealtime()
        Store.log("update: sending ${transfer.size} bytes, ${if (compressed) "compressed" else "plain"}, ${link?.maxWrite} per write")
        link?.writeUpdate(transfer.begin()) { if (!it) refused() }
    }

    private fun send(offset: Int) {
        if (over) return
        val l = link ?: return
        watch()
        if (offset >= transfer.size) {
            Store.log("update: sent in ${(SystemClock.elapsedRealtime() - startedAt) / 1000} s")
            ui.onProgress(Coupler.Result.RUNNING, "Checking the firmware on the module…")
            l.writeUpdate(transfer.end()) { if (!it) refused() }
            return
        }
        val chunk = transfer.data(offset, l.maxWrite)
        val next = offset + chunk.size - 5
        // Every fifth write waits for the module, so it is never flooded.
        val ack = !fast || ++writes % 5 == 0 || next >= transfer.size
        l.writeUpdate(chunk, ack) { ok ->
            if (!ok) return@writeUpdate refused()
            val percent = (next * 100L / transfer.size).toInt()
            if (percent != (offset * 100L / transfer.size).toInt()) ui.onProgress(Coupler.Result.RUNNING, "Sending… $percent %")
            send(next)
        }
    }

    /** Give the module's own reason (a notification) a moment to arrive before the generic one. */
    private fun refused() {
        main.postDelayed({ finish(Coupler.Result.FAILED, "The module refused the update. It keeps its current firmware.") }, 500)
    }

    private fun watch() {
        main.removeCallbacks(silence)
        main.postDelayed(silence, 20_000)
    }

    private fun verify(address: String) {
        ui.onProgress(Coupler.Result.RUNNING, "Restarting with the new firmware…")
        var attempt = 0
        fun tryOnce() {
            if (over) return
            attempt++
            var answered = false
            fun retry(why: String) {
                if (answered || over) return
                answered = true
                link?.close()
                if (attempt < 6) main.postDelayed({ tryOnce() }, 3000)
                else finish(Coupler.Result.FAILED, "$why Without a connection the module returns to its old firmware after 5 minutes.")
            }
            val l = WinkLink(context, object : WinkLink.Events {
                override fun onLink(link: Link, problem: String?) {
                    if (link == Link.DISCONNECTED) retry("The module can't be reached after the update.")
                    // Connected, but the answer got lost.
                    if (link == Link.CONNECTED) main.postDelayed({ retry("The module does not answer after the update.") }, 10_000)
                }

                override fun onNotice(notice: Notice) {
                    if (notice is Notice.Version) Store.setVersion(address, notice.version)
                    if (notice !is Notice.Build || answered || over) return
                    answered = true
                    if (notice.build == fw.build) finish(Coupler.Result.OK, "Runs ${fw.version} (${fw.build})")
                    else finish(Coupler.Result.FAILED, "The new firmware did not start; the module went back to the old one (${notice.build}).")
                }
            })
            link = l
            l.connect(address)
        }
        main.postDelayed({ tryOnce() }, 4000)
    }

    private fun finish(result: Coupler.Result, detail: String) {
        if (over) return
        over = true
        main.removeCallbacksAndMessages(null)
        Store.log("update: $detail")
        // Let the STATUS exchange finish before dropping the link.
        val l = link
        link = null
        main.postDelayed({ l?.close() }, 300)
        ui.onProgress(result, detail)
    }
}
