package de.wtzg.probewink

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout
import java.io.IOException
import java.util.concurrent.Executors

/** Firmware update: the latest GitHub release (or a file), sent over Bluetooth to the RH and then the LH module. */
class UpdateActivity : Activity() {

    private lateinit var releaseRow: UiKit.Row
    private lateinit var appRow: UiKit.Row
    private lateinit var fileRow: UiKit.Row
    private lateinit var rows: Map<Side, UiKit.Row>
    private lateinit var button: Button
    private val worker = Executors.newSingleThreadExecutor()
    private var release: Release? = null
    private var firmware: Firmware? = null      // downloaded, or from a file
    private var fromFile = false
    private var updater: Updater? = null
    private var busy = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Store.init(this)
        setContentView(R.layout.activity_list)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        UiKit.topBar(this, "Update firmware", back = true)
        val list = findViewById<LinearLayout>(R.id.list)
        UiKit.note(list,
            "Flick the headlamp switch once to wake the modules, and keep this screen open near the car. " +
                "Each module takes about a minute. If something goes wrong, it keeps its old firmware.", top = 4)
        val source = UiKit.section(list, "Firmware")
        releaseRow = UiKit.row(source, R.drawable.ic_info, "Latest version", "Checking…") {
            if (!busy) {
                fromFile = false
                fileRow.summary("For your own builds (.bin)")
                check()
            }
        }
        val app = packageManager.getPackageInfo(packageName, 0).versionName ?: "0"
        appRow = UiKit.row(source, R.drawable.ic_widgets, "This app", app) {
            // The browser downloads the APK; Android then asks whether to install it.
            release?.takeIf { it.newerThan(app) }?.apkUrl?.let { startActivity(Intent(Intent.ACTION_VIEW, android.net.Uri.parse(it))) }
        }
        fileRow = UiKit.row(source, R.drawable.ic_code, "Use a file instead", "For your own builds (.bin)", chevron = true) { choose() }
        val mods = UiKit.section(list, "Modules")
        // RH first: the LH module is the one that takes all other commands.
        rows = linkedMapOf(
            Side.RH to UiKit.row(mods, R.drawable.ic_bluetooth, "RH module"),
            Side.LH to UiKit.row(mods, R.drawable.ic_bluetooth, "LH module"),
        )
        button = Button(this, null, 0, R.style.Btn_Primary).apply {
            text = "Update"
            setOnClickListener { if (busy) cancel() else start() }
        }
        list.addView(button, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
            topMargin = UiKit.dp(this@UpdateActivity, 24)
        })
        render()
        check()
    }

    private fun address(side: Side) = if (side == Side.LH) Store.address else Store.rhAddress

    private fun render() {
        for ((side, row) in rows) {
            row.summary(address(side) ?: "Not chosen in Settings, will be skipped")
            UiKit.status(row, null)
        }
        enable()
    }

    private fun enable() {
        button.isEnabled = busy || (firmware != null || release != null) && rows.keys.any { address(it) != null }
    }

    /** Run [work] off the main thread and hand its result, or a message, back. */
    private fun <T> background(work: () -> T, done: (T?, String?) -> Unit) = worker.execute {
        var problem: String? = null
        val result = try {
            work()
        } catch (e: IOException) {
            problem = "No connection to GitHub (${e.message}). Tap to try again."
            null
        } catch (e: IllegalArgumentException) {
            problem = e.message
            null
        } catch (_: org.json.JSONException) {
            problem = "Unexpected answer from GitHub."
            null
        }
        runOnUiThread { if (!isDestroyed) done(result, problem) }
    }

    private fun check() {
        releaseRow.summary("Checking…")
        background({ Release.latest() }) { r, problem ->
            release = r
            val app = packageManager.getPackageInfo(packageName, 0).versionName ?: "0"
            appRow.summary(if (r?.apkUrl != null && r.newerThan(app)) "$app · tap to get ${r.version}, best before updating the modules" else app)
            if (r != null) describe(r) else releaseRow.summary(problem ?: "Nothing released yet")
            enable()
        }
    }

    private fun describe(r: Release) = releaseRow.summary(
        listOf("${r.version} (installed: LH ${Store.version ?: "unknown"}, RH ${Store.rhVersion ?: "unknown"})", r.notes)
            .filter { it.isNotEmpty() }.joinToString("\n\n"),
    )

    private fun choose() {
        if (busy) return
        @Suppress("DEPRECATION")   // the replacement needs AndroidX
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"), 1)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        val uri = data?.data ?: return
        if (requestCode != 1 || resultCode != RESULT_OK) return
        fromFile = false
        firmware = null
        try {
            val bytes = contentResolver.openInputStream(uri)?.use { Release.readUpTo(it, Firmware.MAX_IMAGE + 1) } ?: throw IOException()
            val fw = Firmware.parse(bytes)
            firmware = fw
            fromFile = true
            fileRow.summary("Using ${fw.version} (build ${fw.build}) from the file")
        } catch (e: IllegalArgumentException) {
            fileRow.summary(e.message)
        } catch (_: IOException) {
            fileRow.summary("The file can't be read.")
        }
        render()
    }

    private fun start() {
        if (!MainActivity.hasBluetooth(this)) {
            requestPermissions(MainActivity.neededPermissions().toTypedArray(), 1)
            return
        }
        render()
        busy = true
        button.text = "Cancel"
        val r = release
        if (fromFile || r == null || firmware?.version == r.version) return send()
        releaseRow.summary("Downloading ${r.version}…")
        background({ r.download() }) { fw, problem ->
            releaseRow.summary(problem ?: "${r.version} downloaded")
            if (!busy) return@background
            firmware = fw
            if (fw == null) stopped("Try again") else send()
        }
    }

    private fun send() {
        // The app's own connection would compete for the module.
        WinkService.disconnect(this)
        next(rows.keys.filter { address(it) != null })
    }

    private fun next(sides: List<Side>) {
        val fw = firmware
        val side = sides.firstOrNull()
        if (side == null || fw == null) return stopped("Update again")
        val row = rows.getValue(side)
        updater = Updater(this, fw, object : Updater.Ui {
            override fun onProgress(result: Coupler.Result, detail: String) {
                row.summary(detail)
                UiKit.status(row, result)
                if (result == Coupler.Result.OK) {
                    release?.let { describe(it) }
                    next(sides.drop(1))
                }
                if (result == Coupler.Result.FAILED) stopped("Try again")
            }
        }).also { it.start(address(side)!!) }
    }

    private fun stopped(label: String) {
        updater = null
        busy = false
        button.text = label
        enable()
    }

    private fun cancel() {
        updater?.cancel()
        stopped("Update")
        render()
    }

    override fun onDestroy() {
        updater?.cancel()
        worker.shutdownNow()
        super.onDestroy()
    }
}
