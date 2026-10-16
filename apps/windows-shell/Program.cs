// The Windows shell of the local Web UI (D53, SPEC-control-api CA4).
namespace Cpfs.WindowsShell;

internal static class Program
{
    [STAThread]
    private static void Main()
    {
        // One shell at a time: a second start brings nothing up twice.
        using var single = new Mutex(initiallyOwned: true, "Local\\cpfs-windows-shell", out bool first);
        if (!first)
        {
            MessageBox.Show("cpfs đang chạy rồi: mở nó từ biểu tượng ở khay hệ thống.", "cpfs");
            return;
        }
        ApplicationConfiguration.Initialize();
        AgentSettings settings;
        try
        {
            settings = AgentSettings.Load(Path.Combine(AppContext.BaseDirectory, "agent.conf"));
        }
        catch (Exception e) when (e is IOException or InvalidDataException or UnauthorizedAccessException)
        {
            MessageBox.Show($"Không đọc được agent.conf cạnh cpfs.exe:\n{e.Message}", "cpfs");
            return;
        }
        Application.Run(new ShellForm(settings));
    }
}
