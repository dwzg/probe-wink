package de.wtzg.probewink

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.os.Bundle
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast

/** Connection log: every command, reply and link event since the app started. */
class LogActivity : Activity() {
    private val render: () -> Unit = { render() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        Store.init(this)
        setContentView(R.layout.activity_log)
        UiKit.topBar(
            this, "Connection log", back = true,
            action = R.drawable.ic_delete to { Store.clearLog() },
            action2 = R.drawable.ic_copy to {
                getSystemService(ClipboardManager::class.java)
                    .setPrimaryClip(ClipData.newPlainText("ProbeWink log", Store.logText()))
                Toast.makeText(this, "Log copied", Toast.LENGTH_SHORT).show()
            },
            actionDesc = "Clear", action2Desc = "Copy",
        )
    }

    override fun onStart() {
        super.onStart()
        Store.listen(render)
        render()
    }

    override fun onStop() {
        Store.unlisten(render)
        super.onStop()
    }

    /** Follows new entries only while the end is in view. */
    private fun render() {
        val view = findViewById<TextView>(R.id.log)
        // New text would drop the selection; it catches up with the next entry.
        if (view.hasSelection()) return
        val text = Store.logText().ifEmpty { "Nothing yet. Connect to the module to see traffic here." }
        val old = view.text.toString()
        if (text == old) return
        val scroll = findViewById<ScrollView>(R.id.log_scroll)
        val follow = !scroll.canScrollVertically(1)
        // Once the log is full its oldest entries go: move up by their height.
        val gone = old.indexOf(text.substringBefore('\n')).coerceAtLeast(0)
        val y = scroll.scrollY - (view.layout?.run { getLineTop(getLineForOffset(gone)) } ?: 0)
        view.text = text
        scroll.post { scroll.scrollTo(0, if (follow) view.height else y.coerceAtLeast(0)) }
    }
}
