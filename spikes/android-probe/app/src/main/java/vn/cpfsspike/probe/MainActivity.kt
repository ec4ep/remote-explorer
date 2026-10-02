package vn.cpfsspike.probe

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.provider.Settings
import android.widget.Button
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** One screen of buttons; every result also goes to probe.log so adb can read it. */
class MainActivity : Activity() {
    private lateinit var out: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        ProbeLog.ensureChannel(this)
        val col = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL; setPadding(32, 64, 32, 32) }
        fun button(label: String, action: () -> Unit) =
            col.addView(Button(this).apply { text = label; isAllCaps = false; setOnClickListener { action() } })
        button("1. All files access") {
            startActivity(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, Uri.parse("package:$packageName")))
        }
        button("2. Storage tests (60 s FileObserver window)") {
            show("running…")
            Thread { val text = StorageTests.run(this); runOnUiThread { show(text) } }.start()
        }
        button("3. Schedule periodic work (15 min)") { SyncWorker.schedule(this); show("periodic work scheduled") }
        button("4. Sync now (UIDT)") { show("UIDT schedule result: ${NowJobService.schedule(this)}") }
        button("5. Short foreground service (30 s)") { startForegroundService(Intent(this, ShortFgsService::class.java)) }
        button("6. Ask to ignore battery optimizations") {
            startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
        }
        button("7. Trash a test file through the system dialog") { StorageTests.trashWithDialog(this) }
        button("Show log tail") { show(ProbeLog.tail(this, 30)) }
        out = TextView(this).apply { textSize = 12f; setTextIsSelectable(true) }
        col.addView(out)
        setContentView(ScrollView(this).apply { addView(col) })

        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        val core = runCatching { uniffi.cpfs_probe_core.coreInfo() }.getOrElse { "UniFFI FAILED: $it" }
        ProbeLog.event(this, "app_open", mapOf("core" to core))
        show("core: $core\n${ProbeLog.state(this)}")
    }

    @Deprecated("startIntentSenderForResult needs this callback in a plain Activity")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == 7) {
            val files = StorageTests.trashDialogFiles()
            ProbeLog.event(this, "trash_dialog", mapOf("result_ok" to (resultCode == RESULT_OK), "files" to files.toString()))
            show("trash dialog result ok=${resultCode == RESULT_OK}, files now: $files")
        }
    }

    private fun show(text: String) { out.text = text }
}
