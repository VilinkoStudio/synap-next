using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Synap.Desktop;

public sealed partial class SlotPreview : UserControl
{
    public SlotPreview()
    {
        InitializeComponent();
        BodyText.Text = SampleVisuals.Body;
        Density.SelectionChanged += (_, _) => ShowDensity();
        Density.SelectedItem = "card";
        ShowDensity();
    }

    private void ShowDensity()
    {
        var density = Density.SelectedItem as string;
        FramePanel.HorizontalAlignment = density == "chip" ? HorizontalAlignment.Left : HorizontalAlignment.Stretch;
        Meta.Visibility = Trail.Visibility = density == "chip" ? Visibility.Collapsed : Visibility.Visible;
        Details.Visibility = density is "card" or "page" ? Visibility.Visible : Visibility.Collapsed;
        BodyText.MaxLines = density == "page" ? 0 : 2;
        Cover.MaxHeight = density == "page" ? 240 : 96;
    }
}
