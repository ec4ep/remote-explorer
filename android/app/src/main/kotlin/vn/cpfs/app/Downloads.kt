package vn.cpfs.app

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.webkit.JavascriptInterface
import java.io.IOException
import java.io.OutputStream
import java.net.HttpURLConnection
import java.net.URL

/**
 * "Tải về" in the WebView (D58): the page cannot hand a `blob:` file to Android, so it asks
 * here. The file comes from the agent's own API, part by part, at the address the agent of this
 * process gives now ([addressNow]: never a remembered one, which another app could hold by
 * then), and goes to Download/CPFS through MediaStore under a new name (MediaStore never
 * replaces a file there). A download that fails stays pending and the system removes it;
 * nothing is deleted here.
 */
class Downloads(
    private val context: Context,
    private val addressNow: () -> String?,
    private val done: (op: String, code: String) -> Unit,
) {
    /** Called by the page (`window.CpfsAndroid.save`) once the agent holds the whole file. */
    @JavascriptInterface
    fun save(op: String, name: String, size: Double) {
        if (!AgentConf.isOpId(op) || !AgentConf.isFileName(name) || !(size >= 0)) {
            done(op, "ui.bad_request")
            return
        }
        Thread({ done(op, guarded(op, name, size.toLong())) }, "cpfs-download").start()
    }

    /** Whatever goes wrong ends as a code for the page; nothing escapes to stop the app. */
    private fun guarded(op: String, name: String, size: Long): String =
        try {
            fetch(op, name, size)
        } catch (e: IOException) {
            Agent.log("download failed: ${e.javaClass.simpleName}")
            "fs.io"
        } catch (e: AgentRefused) {
            e.code
        } catch (e: RuntimeException) {
            // MediaStore refuses (too many files of that name, no room): no path in the log.
            Agent.log("download refused: ${e.javaClass.simpleName}")
            "fs.io"
        }

    private fun fetch(op: String, name: String, size: Long): String {
        val address = addressNow() ?: return "ui.not_ready"
        val origin = AgentConf.origin(address) ?: return "ui.token"
        val token = AgentConf.token(address) ?: return "ui.token"
        val resolver = context.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, name)
            put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/CPFS")
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val target = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: return "fs.io"
        val out = resolver.openOutputStream(target) ?: return "fs.io"
        val got = out.use { copy(origin, token, op, size, it) }
        // A short file is not saved as whole: it stays pending, and the agent keeps its copy.
        if (got != size) return "op.short"
        finish(target)
        try {
            request(origin, token, "DELETE", "ops/$op/file").disconnect()
        } catch (e: IOException) {
            // Saved all the same; the agent lets its copy go at its next start.
            Agent.log("download saved, agent copy kept: ${e.javaClass.simpleName}")
        } catch (e: AgentRefused) {
            Agent.log("download saved, agent copy kept: ${e.code}")
        }
        return ""
    }

    /** Reads parts until the agent's size is reached (or it has nothing more); bytes read. */
    private fun copy(origin: String, token: String, op: String, size: Long, out: OutputStream): Long {
        var got = 0L
        var part = 0
        while (part == 0 || got < size) {
            val connection = request(origin, token, "GET", "ops/$op/file?part=$part")
            try {
                val read = connection.inputStream.use { it.copyTo(out) }
                got += read
                if (read == 0L) break
            } finally {
                connection.disconnect()
            }
            part += 1
        }
        return got
    }

    private fun finish(target: Uri) {
        val values = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
        context.contentResolver.update(target, values, null, null)
    }

    private fun request(origin: String, token: String, method: String, path: String):
        HttpURLConnection {
        val connection = URL("$origin/api/v1/$path").openConnection() as HttpURLConnection
        connection.requestMethod = method
        connection.instanceFollowRedirects = false
        connection.useCaches = false
        connection.connectTimeout = CONNECT_MS
        connection.readTimeout = READ_MS
        connection.setRequestProperty("Authorization", "Bearer $token")
        connection.setRequestProperty("Origin", origin)
        val status = connection.responseCode
        if (status != HttpURLConnection.HTTP_OK) {
            connection.disconnect()
            throw AgentRefused("http.$status")
        }
        return connection
    }

    private class AgentRefused(val code: String) : Exception(code)

    private companion object {
        const val CONNECT_MS = 5_000
        const val READ_MS = 60_000
    }
}
