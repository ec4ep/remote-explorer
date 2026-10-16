namespace Cpfs.WindowsShell;

/// <summary>
/// What the shell needs from the agent's configuration file: where the agent keeps its state
/// (the UI's access token is there) and the port of the local UI.
/// </summary>
internal sealed record AgentSettings(string ConfigPath, string StateDir, int UiPort)
{
    private const int DefaultUiPort = 47390;

    public static AgentSettings Load(string path)
    {
        string? stateDir = null;
        int port = DefaultUiPort;
        foreach (string raw in File.ReadAllLines(path))
        {
            string line = raw.Trim();
            if (line.Length == 0 || line.StartsWith('#'))
            {
                continue;
            }
            int eq = line.IndexOf('=');
            if (eq < 0)
            {
                continue;
            }
            string key = line[..eq].Trim();
            string value = line[(eq + 1)..].Trim();
            if (key == "state_dir")
            {
                stateDir = value;
            }
            else if (key == "ui_port")
            {
                if (!int.TryParse(value, out port) || port is < 1 or > 65535)
                {
                    throw new InvalidDataException("ui_port: 1-65535");
                }
            }
        }
        if (string.IsNullOrEmpty(stateDir))
        {
            throw new InvalidDataException("missing state_dir");
        }
        return new AgentSettings(path, stateDir, port);
    }

    /// <summary>The only origin the window may show.</summary>
    public string Origin => $"http://127.0.0.1:{UiPort}/";

    /// <summary>The access token the agent wrote at its start.</summary>
    public string ReadToken() => File.ReadAllText(Path.Combine(StateDir, "ui.token")).Trim();
}
