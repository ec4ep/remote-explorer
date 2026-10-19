package vn.cpfs.app

import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Typeface
import android.net.Uri
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.InputType
import android.view.Gravity
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import java.io.File
import org.json.JSONObject

/**
 * Three screens: the first setup (this phone's key, the configuration), the request for access
 * to all files, then the agent's own UI in a WebView (D57), the one the desktops open.
 */
class MainActivity : Activity() {
    private val main = Handler(Looper.getMainLooper())
    private var web: WebView? = null
    private var loaded: String? = null
    private var chooser: ValueCallback<Array<Uri>>? = null
    private var tries = 0

    override fun onResume() {
        super.onResume()
        show()
    }

    private fun show() {
        val config = Agent.config(this)
        when {
            config == null -> setup(null)
            !Environment.isExternalStorageManager() -> storage()
            else -> agent(config)
        }
    }

    /** The first screen: this phone's key to admit it on the root, and the configuration. */
    private fun setup(current: String?) {
        web?.destroy()
        web = null
        loaded = null
        val stateDir = Agent.stateDir(this).path
        val column = column()
        column.addView(text(getString(R.string.setup_title), 20f))
        column.addView(text(getString(R.string.setup_key), 14f))
        val key = try {
            Native.showKey("state_dir = $stateDir\n")
        } catch (e: RuntimeException) {
            getString(R.string.setup_no_key, e.message)
        }
        column.addView(text(key, 13f).apply {
            typeface = Typeface.MONOSPACE
            setTextIsSelectable(true)
        })
        column.addView(button(getString(R.string.setup_copy)) {
            val clipboard = getSystemService(ClipboardManager::class.java)
            clipboard.setPrimaryClip(ClipData.newPlainText("cpfs key", key))
            Toast.makeText(this, R.string.setup_copied, Toast.LENGTH_SHORT).show()
        })
        column.addView(text(getString(R.string.setup_config), 14f))
        val edit = EditText(this).apply {
            setText(current ?: AgentConf.template(stateDir))
            typeface = Typeface.MONOSPACE
            textSize = 13f
            inputType = InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_FLAG_MULTI_LINE or
                InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            gravity = Gravity.TOP
            minLines = 8
        }
        column.addView(edit)
        val error = text("", 14f).apply { setTextColor(ERROR) }
        column.addView(error)
        column.addView(button(getString(R.string.setup_save)) {
            val text = AgentConf.withLocal(edit.text.toString(), stateDir)
            try {
                Native.check(text)
                // Saving is the user's choice of the sync folder: made if missing, then marked.
                AgentConf.value(text, "item_root")?.let { File(it).mkdirs() }
                Native.markRoot(text)
                Agent.save(this, text)
                show()
            } catch (e: RuntimeException) {
                error.text = getString(R.string.setup_bad, e.message)
            }
        })
        setContentView(ScrollView(this).apply { addView(column) })
    }

    /** Without access to all files the agent does not run (I9). */
    private fun storage() {
        web?.destroy()
        web = null
        loaded = null
        val column = column()
        column.addView(text(getString(R.string.storage_title), 20f))
        column.addView(text(getString(R.string.storage_text), 14f))
        column.addView(button(getString(R.string.storage_grant)) {
            startActivity(
                Intent(
                    Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                    Uri.fromParts("package", packageName, null),
                ),
            )
        })
        setContentView(column)
    }

    /** The agent runs in its service; its UI opens here once this process listens for it. */
    private fun agent(config: String) {
        try {
            Native.check(config)
        } catch (e: RuntimeException) {
            Agent.log("configuration refused", e)
            setup(config)
            return
        }
        SyncJob.schedule(this)
        SyncService.start(this)
        if (web == null) setContentView(text(getString(R.string.ui_waiting), 16f))
        tries = 0
        waitForUi(config)
    }

    /**
     * Asks the agent of this process where its UI listens, until it does: the port changes at
     * each start and only the agent knows it, so no other app can stand in for it (D58, H1).
     */
    private fun waitForUi(config: String) {
        val address = try {
            Native.uiAddress(config)
        } catch (e: RuntimeException) {
            null
        }
        when {
            address == null && tries < LOAD_TRIES -> {
                tries += 1
                main.postDelayed({ waitForUi(config) }, LOAD_RETRY_MS)
            }
            address == null -> setContentView(text(getString(R.string.ui_failed), 16f))
            address != loaded -> open(config, address)
        }
    }

    private fun open(config: String, address: String) {
        web?.destroy()
        val view = WebView(this)
        view.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = false
        }
        val origin = Uri.parse(address)
        view.webViewClient = object : WebViewClient() {
            // Only the agent's own pages; anything else stays out of this view.
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) =
                !sameOrigin(request.url, origin)

            override fun onReceivedError(
                view: WebView,
                request: WebResourceRequest,
                error: WebResourceError,
            ) {
                // Never load the old address again blindly: ask the agent where its UI is now.
                if (request.isForMainFrame && tries < LOAD_TRIES) {
                    tries += 1
                    loaded = null
                    main.postDelayed({ waitForUi(config) }, LOAD_RETRY_MS)
                }
            }
        }
        view.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                view: WebView,
                callback: ValueCallback<Array<Uri>>,
                params: FileChooserParams,
            ): Boolean {
                chooser?.onReceiveValue(null)
                chooser = callback
                startActivityForResult(params.createIntent(), PICK_FILE)
                return true
            }
        }
        // The page's "Tải về" saves through the app (D58); it talks only to where the agent of
        // this process says its UI is, at the moment it does.
        val now = {
            try {
                Native.uiAddress(config)
            } catch (e: RuntimeException) {
                null
            }
        }
        val downloads = Downloads(this, now) { op, code ->
            main.post {
                val call = "window.cpfsAndroidSaved(${JSONObject.quote(op)}, ${JSONObject.quote(code)})"
                web?.evaluateJavascript(call, null)
            }
        }
        view.addJavascriptInterface(downloads, "CpfsAndroid")
        // When the agent stops ("Thoát" in the page, the system's time limit), the page goes:
        // it must not keep calling a port nobody holds any more.
        SyncService.onStopped = { main.post { closeUi() } }
        setContentView(view)
        web = view
        loaded = address
        view.loadUrl(address)
    }

    private fun closeUi() {
        web?.destroy()
        web = null
        loaded = null
        finish()
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == PICK_FILE) {
            chooser?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data))
            chooser = null
            return
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(Menu.NONE, MENU_CONFIG, Menu.NONE, R.string.menu_config)
        menu.add(Menu.NONE, MENU_STOP, Menu.NONE, R.string.menu_stop)
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean =
        when (item.itemId) {
            MENU_CONFIG -> {
                SyncService.onStopped = null
                SyncService.stop(this)
                setup(Agent.config(this))
                true
            }
            MENU_STOP -> {
                SyncService.onStopped = null
                SyncService.stop(this)
                finish()
                true
            }
            else -> super.onOptionsItemSelected(item)
        }

    /** Back goes back in the agent's UI first, then leaves the app. */
    private val back = OnBackInvokedCallback {
        val view = web
        if (view != null && view.canGoBack()) view.goBack() else finish()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        onBackInvokedDispatcher.registerOnBackInvokedCallback(
            OnBackInvokedDispatcher.PRIORITY_DEFAULT,
            back,
        )
    }

    override fun onDestroy() {
        SyncService.onStopped = null
        web?.destroy()
        onBackInvokedDispatcher.unregisterOnBackInvokedCallback(back)
        super.onDestroy()
    }

    private fun column() = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        val pad = (PADDING_DP * resources.displayMetrics.density).toInt()
        setPadding(pad, pad, pad, pad)
    }

    private fun text(value: String, size: Float) = TextView(this).apply {
        text = value
        textSize = size
        setPadding(0, 0, 0, (size / 2).toInt())
    }

    private fun button(label: String, action: (View) -> Unit) = Button(this).apply {
        text = label
        setOnClickListener(action)
    }

    companion object {
        private const val PICK_FILE = 1
        private const val MENU_CONFIG = 1
        private const val MENU_STOP = 2
        private const val LOAD_TRIES = 30
        private const val LOAD_RETRY_MS = 1_000L
        private const val PADDING_DP = 16
        private const val ERROR = 0xFFB91C1C.toInt()

        fun sameOrigin(url: Uri, origin: Uri): Boolean =
            url.scheme == origin.scheme && url.host == origin.host && url.port == origin.port
    }
}
