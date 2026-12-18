using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using System.Runtime.InteropServices;
using System.Text.Json;
using Windows.Graphics;

namespace Synap.Desktop;

internal record WindowPreferences(int Theme = 0, double? X = null, double? Y = null,
    double Width = 1100, double Height = 720, bool Maximized = false)
{
    internal static WindowPreferences Read(string path)
    {
        try
        {
            if (File.Exists(path) && JsonSerializer.Deserialize<WindowPreferences>(File.ReadAllText(path))
                is { Theme: >= 0 and <= 2, Width: > 0, Height: > 0 } saved)
                return saved;
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException or JsonException)
        {
            System.Diagnostics.Trace.WriteLine(e.Message);
        }
        return new();
    }
}

public sealed partial class MainWindow
{
    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(nint hwnd);
    private double Scale => GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(this)) / 96d;
    private WindowPreferences _bounds = new();

    private void RestorePreferences()
    {
        _bounds = WindowPreferences.Read(_preferences);
        Root.RequestedTheme = (ElementTheme)_bounds.Theme;
        var scale = Scale;
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        int Pixels(double value) => (int)Math.Round(value * scale);
        int w = Math.Min(Pixels(Math.Max(460, _bounds.Width)), area.Width);
        int h = Math.Min(Pixels(Math.Max(360, _bounds.Height)), area.Height);
        var rect = new RectInt32(area.X + (area.Width - w) / 2, area.Y + (area.Height - h) / 2, w, h);
        if (_bounds.X is double x && _bounds.Y is double y &&
            DisplayArea.GetFromPoint(new(Pixels(x + 64), Pixels(y + 16)), DisplayAreaFallback.None) != null)
        {
            rect.X = Pixels(x);
            rect.Y = Pixels(y);
        }
        AppWindow.MoveAndResize(rect);
        if (_bounds.Maximized && AppWindow.Presenter is OverlappedPresenter presenter) presenter.Maximize();
        AppWindow.Changed += (_, e) =>
        {
            if (!_closed && (e.DidSizeChange || e.DidPositionChange || e.DidPresenterChange))
                RememberBounds();
        };
        AppWindow.Closing += (_, _) => SavePreferences();
    }

    private void RememberBounds()
    {
        if (AppWindow.Presenter is not OverlappedPresenter presenter ||
            presenter.State == OverlappedPresenterState.Minimized) return;
        if (presenter.State == OverlappedPresenterState.Maximized)
        {
            _bounds = _bounds with { Maximized = true };
            return;
        }
        var scale = Scale;
        var position = AppWindow.Position;
        var size = AppWindow.Size;
        _bounds = new(ThemeIndex, position.X / scale, position.Y / scale, size.Width / scale, size.Height / scale);
    }

    private void SavePreferences()
    {
        RememberBounds();
        try
        {
            Directory.CreateDirectory(AppFolder);
            File.WriteAllText(_preferences, JsonSerializer.Serialize(_bounds with { Theme = ThemeIndex }));
        }
        catch (Exception e) when (e is IOException or UnauthorizedAccessException)
        {
            System.Diagnostics.Trace.WriteLine(e.Message);
        }
    }
}
