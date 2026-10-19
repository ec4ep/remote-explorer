using System.Diagnostics;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

namespace Cpfs.WindowsShell;

/// <summary>
/// The window: the agent's Web UI in WebView2, nothing but 127.0.0.1 on the UI's port. Closing it
/// hides it in the tray; "Thoát" stops the agent through its API and leaves.
/// </summary>
internal sealed class ShellForm : Form
{
    private readonly AgentSettings settings;
    private readonly WebView2 view = new() { Dock = DockStyle.Fill };
    private readonly NotifyIcon tray = new();
    private readonly HttpClient http = new(new HttpClientHandler { UseProxy = false })
    {
        Timeout = TimeSpan.FromSeconds(5),
    };
    private readonly string logPath;
    private Process? agent;
    private bool exiting;

    public ShellForm(AgentSettings settings)
    {
        this.settings = settings;
        logPath = Path.Combine(AppContext.BaseDirectory, "cpfs-agent.log");
        Text = "cpfs — đồng bộ thư mục";
        Width = 1100;
        Height = 760;
        Icon = SystemIcons.Application;
        Controls.Add(view);
        var menu = new ContextMenuStrip();
        menu.Items.Add("Mở cpfs", null, (_, _) => ShowWindow());
        menu.Items.Add("Thoát", null, async (_, _) => await ExitAsync());
        tray.Icon = SystemIcons.Application;
        tray.Text = "cpfs";
        tray.ContextMenuStrip = menu;
        tray.Visible = true;
        tray.DoubleClick += (_, _) => ShowWindow();
        Load += async (_, _) => await StartAsync();
        FormClosing += OnClosing;
    }

    private void ShowWindow()
    {
        Show();
        WindowState = FormWindowState.Normal;
        Activate();
    }

    private void OnClosing(object? sender, FormClosingEventArgs e)
    {
        if (!exiting && e.CloseReason == CloseReason.UserClosing)
        {
            e.Cancel = true;
            Hide();
            tray.ShowBalloonTip(3000, "cpfs", "Vẫn đang đồng bộ. Mở lại từ biểu tượng này.", ToolTipIcon.Info);
        }
    }

    private async Task<bool> UiUpAsync()
    {
        try
        {
            using var response = await http.GetAsync(settings.Origin);
            return response.IsSuccessStatusCode;
        }
        catch (Exception e) when (e is HttpRequestException or TaskCanceledException)
        {
            return false;
        }
    }

    private async Task StartAsync()
    {
        if (!await UiUpAsync())
        {
            StartAgent();
            var deadline = DateTime.UtcNow.AddSeconds(60);
            while (!await UiUpAsync())
            {
                if (DateTime.UtcNow > deadline || agent is { HasExited: true })
                {
                    MessageBox.Show(
                        $"Agent không mở được giao diện trên {settings.Origin}.\nXem {logPath}.",
                        "cpfs");
                    return;
                }
                await Task.Delay(500);
            }
        }
        try
        {
            string data = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "cpfs", "webview2");
            var environment = await CoreWebView2Environment.CreateAsync(null, data);
            await view.EnsureCoreWebView2Async(environment);
        }
        catch (WebView2RuntimeNotFoundException)
        {
            MessageBox.Show("Máy chưa có Microsoft Edge WebView2 Runtime (Windows 11 có sẵn).", "cpfs");
            return;
        }
        // The token goes only to a server that proves it holds it: another program sitting on
        // the port first would otherwise receive it with the address (D60).
        if (!await ProvesTokenAsync())
        {
            MessageBox.Show(
                $"Một chương trình khác đang giữ {settings.Origin}, không phải agent của cpfs.\n" +
                "Giao diện không mở để không lộ mã truy cập. Tắt chương trình đó rồi mở lại cpfs.",
                "cpfs");
            return;
        }
        CoreWebView2 core = view.CoreWebView2;
        core.Settings.AreDevToolsEnabled = false;
        core.Settings.IsStatusBarEnabled = false;
        core.Settings.AreHostObjectsAllowed = false;
        // Only the agent's own UI: any other address is refused, new windows too.
        core.NavigationStarting += (_, e) =>
        {
            if (!e.Uri.StartsWith(settings.Origin, StringComparison.Ordinal))
            {
                e.Cancel = true;
            }
        };
        core.NewWindowRequested += (_, e) => e.Handled = true;
        core.Navigate($"{settings.Origin}#token={settings.ReadToken()}");
    }

    /// <summary>The agent as a hidden child process; its lines go to a log next to the shell.</summary>
    private void StartAgent()
    {
        var start = new ProcessStartInfo(Path.Combine(AppContext.BaseDirectory, "cpfs-agent.exe"))
        {
            UseShellExecute = false,
            CreateNoWindow = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            WorkingDirectory = AppContext.BaseDirectory,
        };
        start.ArgumentList.Add("--config");
        start.ArgumentList.Add(settings.ConfigPath);
        start.ArgumentList.Add("run");
        RotateLog();
        agent = Process.Start(start);
        if (agent is null)
        {
            return;
        }
        agent.OutputDataReceived += (_, e) => Log(e.Data);
        agent.ErrorDataReceived += (_, e) => Log(e.Data);
        agent.BeginOutputReadLine();
        agent.BeginErrorReadLine();
    }

    private readonly object logLock = new();

    private void Log(string? line)
    {
        if (line is null)
        {
            return;
        }
        lock (logLock)
        {
            File.AppendAllText(logPath, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss} {line}{Environment.NewLine}");
        }
    }

    /// <summary>One older log is kept; the agent writes counts and codes, never file names.</summary>
    private void RotateLog()
    {
        var info = new FileInfo(logPath);
        if (info.Exists && info.Length > 5 * 1024 * 1024)
        {
            File.Move(logPath, logPath + ".old", overwrite: true);
        }
    }

    /// <summary>
    /// Whether the server on the UI's port answers a fresh challenge with the HMAC only the
    /// holder of the token can make (the agent's <c>/proof</c>, D60).
    /// </summary>
    private async Task<bool> ProvesTokenAsync()
    {
        byte[] challenge = RandomNumberGenerator.GetBytes(32);
        string hex = Convert.ToHexString(challenge).ToLowerInvariant();
        try
        {
            string answer = (await http.GetStringAsync($"{settings.Origin}proof?c={hex}")).Trim();
            byte[] message = [.. Encoding.ASCII.GetBytes("cpfs-ui-proof/1\n"), .. challenge];
            byte[] expected = HMACSHA256.HashData(Encoding.ASCII.GetBytes(settings.ReadToken()), message);
            byte[] given = Encoding.ASCII.GetBytes(answer);
            byte[] wanted = Encoding.ASCII.GetBytes(Convert.ToHexString(expected).ToLowerInvariant());
            return CryptographicOperations.FixedTimeEquals(given, wanted);
        }
        catch (Exception e) when (e is HttpRequestException or TaskCanceledException or IOException)
        {
            return false;
        }
    }

    private async Task ExitAsync()
    {
        exiting = true;
        tray.Visible = false;
        try
        {
            if (!await ProvesTokenAsync())
            {
                throw new IOException("the server on the UI's port is not the agent");
            }
            using var request = new HttpRequestMessage(HttpMethod.Post, $"{settings.Origin}api/v1/shutdown");
            request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", settings.ReadToken());
            using var response = await http.SendAsync(request);
        }
        catch (Exception e) when (e is HttpRequestException or TaskCanceledException or IOException)
        {
            Log($"shell: stop request failed: {e.GetType().Name}");
        }
        // Only a process this shell started is ever ended by force, and only if it did not stop.
        if (agent is { HasExited: false } && !agent.WaitForExit(10_000))
        {
            agent.Kill(entireProcessTree: true);
        }
        Close();
        Application.Exit();
    }

    protected override void Dispose(bool disposing)
    {
        if (disposing)
        {
            tray.Dispose();
            http.Dispose();
            view.Dispose();
            agent?.Dispose();
        }
        base.Dispose(disposing);
    }
}
