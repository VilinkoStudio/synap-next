using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;

namespace Synap.Desktop;

public sealed partial class MainWindow
{
    private bool _headerPending;

    private void InitializeHeader()
    {
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(Bar);
        if (AppWindowTitleBar.IsCustomizationSupported())
            AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        SystemBackdrop = new MicaBackdrop();
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Synap.ico"));
        Root.ActualThemeChanged += (_, _) => ApplyCaptionTheme();
        Root.SizeChanged += (_, _) => LayoutHeader();
        SearchSurface.SizeChanged += (_, _) => LayoutHeader();
    }

    private void ApplyCaptionTheme()
    {
        if (_closed || !AppWindowTitleBar.IsCustomizationSupported()) return;
        var title = AppWindow.TitleBar;
        bool dark = Root.ActualTheme == ElementTheme.Dark;
        title.ButtonBackgroundColor = title.ButtonInactiveBackgroundColor = Colors.Transparent;
        title.ButtonForegroundColor = title.ButtonHoverForegroundColor = title.ButtonPressedForegroundColor =
            dark ? Colors.White : Colors.Black;
        title.ButtonInactiveForegroundColor = dark ? Colors.LightGray : Colors.DimGray;
        byte tint = dark ? (byte)255 : (byte)0;
        title.ButtonHoverBackgroundColor = Windows.UI.Color.FromArgb(24, tint, tint, tint);
        title.ButtonPressedBackgroundColor = Windows.UI.Color.FromArgb(40, tint, tint, tint);
    }

    private void LayoutHeader()
    {
        if (_closed || _headerPending || !Root.IsLoaded) return;
        _headerPending = true;
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            _headerPending = false;
            if (_closed || Root.XamlRoot is not { } root) return;
            var scale = root.RasterizationScale;
            var width = Root.ActualWidth;
            // Windows supplies caption insets and pointer regions in physical pixels.
            var caption = Math.Ceiling(AppWindow.TitleBar.RightInset / scale);
            if (caption == 0) caption = 138;
            TitleName.Visibility = width >= 640 ? Visibility.Visible : Visibility.Collapsed;
            TitleLogo.Visibility = width >= 500 ? Visibility.Visible : Visibility.Collapsed;
            BrandColumn.Width = new(width >= 640 ? caption : width >= 500 ? 78 : 44);
            CaptionColumn.Width = new(caption);
            SearchSurface.Visibility = width >= 360 ? Visibility.Visible : Visibility.Collapsed;
            Root.UpdateLayout();

            RectInt32 Bounds(FrameworkElement element)
            {
                var p = element.TransformToVisual(Root).TransformPoint(new(0, 0));
                return new((int)Math.Floor(p.X * scale), (int)Math.Floor(p.Y * scale),
                    (int)Math.Ceiling(element.ActualWidth * scale), (int)Math.Ceiling(element.ActualHeight * scale));
            }

            var regions = new List<RectInt32> { Bounds(TitleBack) };
            if (SearchSurface.Visibility == Visibility.Visible) regions.Add(Bounds(SearchSurface));
            InputNonClientPointerSource.GetForWindowId(AppWindow.Id)
                .SetRegionRects(NonClientRegionKind.Passthrough, regions.ToArray());
        });
    }
}
