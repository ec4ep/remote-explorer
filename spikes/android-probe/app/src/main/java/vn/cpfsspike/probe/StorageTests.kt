package vn.cpfsspike.probe

import android.app.Activity
import android.content.ContentValues
import android.content.Context
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Environment
import android.os.FileObserver
import android.provider.MediaStore
import java.io.File
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** P1.2 storage checks (c)-(f). Everything happens in /storage/emulated/0/CpfsSpike with dummy files. */
object StorageTests {
    val root = File(Environment.getExternalStorageDirectory(), "CpfsSpike")

    fun run(ctx: Context, observeSeconds: Long = 60): String {
        val r = StringBuilder()
        fun line(k: String, v: Any?) { r.append(k).append(": ").append(v).append('\n') }
        line("c all_files_access", Environment.isExternalStorageManager())
        if (!Environment.isExternalStorageManager()) return r.append("grant All files access first\n").toString()
        root.mkdirs()

        // (e) case folding on shared storage
        val case = File(root, "case").apply { deleteRecursively(); mkdirs() }
        File(case, "A.txt").writeText("upper")
        line("e1 a.txt exists after writing A.txt", File(case, "a.txt").exists())
        line("e1 a.txt createNewFile", runCatching { File(case, "a.txt").createNewFile() }.fold({ "$it" }, { "$it" }))
        line("e1 case-only rename A.txt -> a.txt", File(case, "A.txt").renameTo(File(case, "a.txt")))
        line("e1 listing", case.list()?.toList())

        // NFC vs NFD spellings
        val uni = File(root, "uni").apply { deleteRecursively(); mkdirs() }
        File(uni, "Báo.txt").writeText("nfc")
        File(uni, "Báo.txt").writeText("nfd")
        line("e2 NFC and NFD names -> files", uni.list()?.size)

        // write a temp file, then rename it over the target (patch 2026-09 concern)
        val atomic = File(root, "atomic").apply { deleteRecursively(); mkdirs() }
        val target = File(atomic, "doc.txt").apply { writeText("v1") }
        val tmp = File(atomic, ".doc.txt.tmp").apply { writeText("v2") }
        line("e3 File.renameTo over existing", tmp.renameTo(target))
        line("e3 content after renameTo", target.readText())
        val tmp2 = File(atomic, ".doc.txt.tmp2").apply { writeText("v3") }
        line("e3 Files.move ATOMIC_MOVE + REPLACE_EXISTING", runCatching {
            Files.move(tmp2.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
            "ok, content=" + target.readText()
        }.getOrElse { it.toString() })

        // setLastModified and read-back
        val m = File(root, "mtime.txt").apply { writeText("m") }
        val want = 1_700_000_000_000L
        line("e4 setLastModified returned", m.setLastModified(want))
        line("e4 lastModified read back", m.lastModified())
        line("e4 equal", m.lastModified() == want)
        line("e5 sha256 computed in Rust", runCatching { uniffi.cpfs_probe_core.sha256File(m.absolutePath) }.getOrElse { it.toString() })

        // (f) MediaStore trash of a non-media file without a dialog
        line("f1 IS_TRASHED update", trashByUpdate(ctx, File(root, "trash-update.txt")))

        // (d) FileObserver: our own changes now, external ones (adb shell) during the window
        line("d FileObserver", observe(observeSeconds))

        val text = r.toString()
        ProbeLog.event(ctx, "storage_tests", mapOf("result" to text))
        return text
    }

    private fun scan(ctx: Context, f: File): Uri? {
        val latch = CountDownLatch(1)
        var uri: Uri? = null
        MediaScannerConnection.scanFile(ctx, arrayOf(f.absolutePath), null) { _, u -> uri = u; latch.countDown() }
        latch.await(10, TimeUnit.SECONDS)
        return uri
    }

    private fun names(prefixPart: String) = root.list()?.filter { it.contains(prefixPart) }

    private fun trashByUpdate(ctx: Context, f: File): String {
        f.writeText("trash me")
        val uri = scan(ctx, f) ?: return "file not indexed by MediaStore"
        val trashed = runCatching {
            ctx.contentResolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_TRASHED, 1) }, null, null)
        }.fold({ "updated $it row(s)" }, { "update failed: $it" })
        val onDiskTrashed = names("trash-update")
        val restored = runCatching {
            ctx.contentResolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_TRASHED, 0) }, null, null)
        }.fold({ "restored $it row(s)" }, { "restore failed: $it" })
        return "$trashed, on disk $onDiskTrashed; $restored, on disk ${names("trash-update")}"
    }

    /** (f) Trash through the system confirmation dialog; the result is logged in MainActivity.onActivityResult. */
    fun trashWithDialog(a: Activity) {
        Thread {
            root.mkdirs()
            val f = File(root, "trash-dialog.txt").apply { writeText("trash me via the system dialog") }
            val uri = scan(a, f)
            if (uri == null) {
                ProbeLog.event(a, "trash_dialog", mapOf("result" to "not indexed"))
                return@Thread
            }
            val pi = MediaStore.createTrashRequest(a.contentResolver, listOf(uri), true)
            a.runOnUiThread { a.startIntentSenderForResult(pi.intentSender, 7, null, 0, 0, 0) }
        }.start()
    }

    fun trashDialogFiles() = names("trash-dialog")

    private fun observe(seconds: Long): String {
        val events = mutableListOf<String>()
        val observer = object : FileObserver(root, ALL_EVENTS) {
            override fun onEvent(event: Int, path: String?) {
                val kind = when (event and ALL_EVENTS) {
                    CREATE -> "CREATE"; MODIFY -> "MODIFY"; CLOSE_WRITE -> "CLOSE_WRITE"; DELETE -> "DELETE"
                    MOVED_FROM -> "MOVED_FROM"; MOVED_TO -> "MOVED_TO"; ATTRIB -> "ATTRIB"; else -> null
                } ?: return
                synchronized(events) { events.add("$kind:$path") }
            }
        }
        observer.startWatching()
        val f = File(root, "obs.txt")
        f.writeText("1")
        f.appendText("2")
        f.renameTo(File(root, "obs2.txt"))
        File(root, "obs2.txt").delete()
        File(root, "sub-not-watched").mkdirs()
        File(root, "sub-not-watched/inner.txt").writeText("x")
        Thread.sleep(seconds * 1000)
        observer.stopWatching()
        return synchronized(events) { "${events.size} events: ${events.distinct().take(40)}" }
    }
}
