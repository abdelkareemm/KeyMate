using System.Runtime.InteropServices;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Shapes;
using KeyMate.Core;
using Microsoft.Win32;
using Button = System.Windows.Controls.Button;
using CheckBox = System.Windows.Controls.CheckBox;
using ComboBox = System.Windows.Controls.ComboBox;
using Orientation = System.Windows.Controls.Orientation;
using TextBox = System.Windows.Controls.TextBox;
using HorizontalAlignment = System.Windows.HorizontalAlignment;
using Cursors = System.Windows.Input.Cursors;

namespace KeyMate.App;

/// <summary>Theme palette. All colors meet WCAG AA contrast for body text on Surface and Background.</summary>
public sealed record Palette(Color Background, Color Rail, Color Surface, Color SurfaceAlt, Color Hover, Color Stroke, Color Text, Color Muted, Color Accent, Color AccentHover, Color OnAccent, Color Success, Color Warning, Color Danger, bool Dark, bool HighContrast)
{
    static Color C(string hex) => (Color)ColorConverter.ConvertFromString(hex);
    public static Palette Light { get; } = new(C("#F3F4F7"), C("#EBEDF1"), C("#FFFFFF"), C("#F7F8FA"), C("#E3E6EC"), C("#DFE2E8"), C("#1A1C21"), C("#596070"), C("#2459D3"), C("#1C4BB8"), C("#FFFFFF"), C("#18794E"), C("#9A5B0B"), C("#C02940"), false, false);
    public static Palette DarkTheme { get; } = new(C("#1B1C20"), C("#202126"), C("#2A2B31"), C("#24252A"), C("#34363D"), C("#3A3C44"), C("#F1F2F5"), C("#A6AAB5"), C("#7EA6FF"), C("#9BBAFF"), C("#0E1424"), C("#4CC38A"), C("#E7AC52"), C("#FF8394"), true, false);
    public static Palette FromSystemHighContrast() => new(SystemColors.WindowColor, SystemColors.WindowColor, SystemColors.WindowColor, SystemColors.WindowColor, SystemColors.HighlightColor, SystemColors.WindowTextColor, SystemColors.WindowTextColor, SystemColors.WindowTextColor, SystemColors.HighlightColor, SystemColors.HighlightColor, SystemColors.HighlightTextColor, SystemColors.WindowTextColor, SystemColors.WindowTextColor, SystemColors.WindowTextColor, false, true);
}

public enum ButtonKind { Secondary, Primary, Danger, Subtle }

public sealed partial class MainWindow
{
    Palette P = Palette.Light;
    readonly Dictionary<ButtonKind, Style> buttonStyles = new();
    Style? toggleStyle, navStyle;
    const string IconFont = "Segoe Fluent Icons, Segoe MDL2 Assets";

    static SolidColorBrush Brush(Color c) { var b = new SolidColorBrush(c); b.Freeze(); return b; }
    static SolidColorBrush Brush(string color)
    {
        try { return Brush((Color)ColorConverter.ConvertFromString(color)); }
        catch (Exception e) when (e is FormatException or NotSupportedException) { return Brush(Colors.SlateGray); }
    }
    static Color WithAlpha(Color c, byte a) => Color.FromArgb(a, c.R, c.G, c.B);

    static bool SystemPrefersDark()
    {
        try { return Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme", 1) is int v && v == 0; }
        catch (Exception) { return false; }
    }

    Palette ResolvePalette()
    {
        if (SystemParameters.HighContrast) return Palette.FromSystemHighContrast();
        return (ThemeOverride ?? config.Theme) switch { "Dark" => Palette.DarkTheme, "Light" => Palette.Light, _ => SystemPrefersDark() ? Palette.DarkTheme : Palette.Light };
    }

    [DllImport("dwmapi.dll")] static extern int DwmSetWindowAttribute(nint hwnd, int attribute, ref int value, int size);
    void ApplyTitleBar(Window window)
    {
        var hwnd = new WindowInteropHelper(window).Handle; if (hwnd == 0) return;
        int dark = P.Dark ? 1 : 0; DwmSetWindowAttribute(hwnd, 20, ref dark, 4);  // DWMWA_USE_IMMERSIVE_DARK_MODE
        int corner = 2; DwmSetWindowAttribute(hwnd, 33, ref corner, 4);           // DWMWA_WINDOW_CORNER_PREFERENCE: round
    }

    void BuildStyles()
    {
        buttonStyles.Clear();
        buttonStyles[ButtonKind.Secondary] = ButtonStyle(P.Surface, P.Hover, P.Text, P.Stroke);
        buttonStyles[ButtonKind.Primary] = ButtonStyle(P.Accent, P.AccentHover, P.OnAccent, P.Accent);
        buttonStyles[ButtonKind.Danger] = ButtonStyle(P.Surface, WithAlpha(P.Danger, 40), P.Danger, P.Danger);
        buttonStyles[ButtonKind.Subtle] = ButtonStyle(Colors.Transparent, P.Hover, P.Accent, Colors.Transparent);
        toggleStyle = ToggleSwitchStyle();
        navStyle = NavigationStyle();
    }

    Style ButtonStyle(Color background, Color hover, Color foreground, Color border)
    {
        var style = new Style(typeof(Button));
        var chrome = new FrameworkElementFactory(typeof(Border), "chrome");
        chrome.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
        chrome.SetValue(Border.BackgroundProperty, Brush(background));
        chrome.SetValue(Border.BorderBrushProperty, Brush(border));
        chrome.SetValue(Border.BorderThicknessProperty, new Thickness(1));
        chrome.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));
        var presenter = new FrameworkElementFactory(typeof(ContentPresenter));
        presenter.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
        presenter.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
        chrome.AppendChild(presenter);
        var template = new ControlTemplate(typeof(Button)) { VisualTree = chrome };
        var over = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true }; over.Setters.Add(new Setter(Border.BackgroundProperty, Brush(hover), "chrome")); template.Triggers.Add(over);
        var pressed = new Trigger { Property = ButtonBase.IsPressedProperty, Value = true }; pressed.Setters.Add(new Setter(UIElement.OpacityProperty, 0.82, "chrome")); template.Triggers.Add(pressed);
        var focus = new Trigger { Property = UIElement.IsKeyboardFocusedProperty, Value = true }; focus.Setters.Add(new Setter(Border.BorderBrushProperty, Brush(P.Text), "chrome")); focus.Setters.Add(new Setter(Border.BorderThicknessProperty, new Thickness(2), "chrome")); template.Triggers.Add(focus);
        var disabled = new Trigger { Property = UIElement.IsEnabledProperty, Value = false }; disabled.Setters.Add(new Setter(UIElement.OpacityProperty, 0.45, "chrome")); template.Triggers.Add(disabled);
        style.Setters.Add(new Setter(Control.TemplateProperty, template));
        style.Setters.Add(new Setter(Control.ForegroundProperty, Brush(foreground)));
        style.Setters.Add(new Setter(Control.PaddingProperty, new Thickness(16, 7, 16, 8)));
        style.Setters.Add(new Setter(FrameworkElement.MinHeightProperty, 34.0));
        style.Setters.Add(new Setter(FrameworkElement.CursorProperty, Cursors.Hand));
        style.Setters.Add(new Setter(FrameworkElement.FocusVisualStyleProperty, null));
        return style;
    }

    /// <summary>Implicit ComboBox/ComboBoxItem/ScrollBar-free templates so dropdowns follow the palette in light, dark and high contrast.</summary>
    void RegisterControlStyles(ResourceDictionary resources)
    {
        static System.Windows.Data.Binding Parent(string path, System.Windows.Data.BindingMode mode = System.Windows.Data.BindingMode.OneWay) =>
            new(path) { RelativeSource = System.Windows.Data.RelativeSource.TemplatedParent, Mode = mode };

        // Toggle button that forms the closed combo's chrome.
        var toggleChrome = new FrameworkElementFactory(typeof(Border), "chrome");
        toggleChrome.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
        toggleChrome.SetValue(Border.BackgroundProperty, Brush(P.Surface));
        toggleChrome.SetValue(Border.BorderBrushProperty, Brush(P.Stroke));
        toggleChrome.SetValue(Border.BorderThicknessProperty, new Thickness(1));
        var chevron = new FrameworkElementFactory(typeof(TextBlock));
        chevron.SetValue(TextBlock.TextProperty, "\uE70D");
        chevron.SetValue(TextBlock.FontFamilyProperty, new FontFamily(IconFont));
        chevron.SetValue(TextBlock.FontSizeProperty, 11.0);
        chevron.SetValue(TextBlock.ForegroundProperty, Brush(P.Muted));
        chevron.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Right);
        chevron.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        chevron.SetValue(FrameworkElement.MarginProperty, new Thickness(0, 0, 11, 0));
        toggleChrome.AppendChild(chevron);
        var toggleTemplate = new ControlTemplate(typeof(ToggleButton)) { VisualTree = toggleChrome };
        var toggleOver = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true }; toggleOver.Setters.Add(new Setter(Border.BackgroundProperty, Brush(P.Hover), "chrome")); toggleTemplate.Triggers.Add(toggleOver);

        var root = new FrameworkElementFactory(typeof(Grid));
        var toggle = new FrameworkElementFactory(typeof(ToggleButton), "toggle");
        toggle.SetValue(Control.TemplateProperty, toggleTemplate);
        toggle.SetValue(UIElement.FocusableProperty, false);
        toggle.SetValue(ButtonBase.ClickModeProperty, ClickMode.Press);
        toggle.SetBinding(ToggleButton.IsCheckedProperty, Parent(nameof(ComboBox.IsDropDownOpen), System.Windows.Data.BindingMode.TwoWay));
        var focusRing = new FrameworkElementFactory(typeof(Border), "ring");
        focusRing.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
        focusRing.SetValue(Border.BorderThicknessProperty, new Thickness(2));
        focusRing.SetValue(Border.BorderBrushProperty, Brushes.Transparent);
        focusRing.SetValue(UIElement.IsHitTestVisibleProperty, false);
        var selection = new FrameworkElementFactory(typeof(ContentPresenter));
        selection.SetBinding(ContentPresenter.ContentProperty, Parent(nameof(ComboBox.SelectionBoxItem)));
        selection.SetBinding(ContentPresenter.ContentTemplateProperty, Parent(nameof(ComboBox.SelectionBoxItemTemplate)));
        selection.SetValue(UIElement.IsHitTestVisibleProperty, false);
        selection.SetValue(FrameworkElement.MarginProperty, new Thickness(11, 6, 32, 7));
        selection.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        selection.SetValue(System.Windows.Documents.TextElement.ForegroundProperty, Brush(P.Text));
        var popup = new FrameworkElementFactory(typeof(Popup), "popup");
        popup.SetBinding(Popup.IsOpenProperty, Parent(nameof(ComboBox.IsDropDownOpen)));
        popup.SetValue(Popup.PlacementProperty, PlacementMode.Bottom);
        popup.SetValue(Popup.AllowsTransparencyProperty, true);
        popup.SetValue(Popup.FocusableProperty, false);
        popup.SetValue(Popup.PopupAnimationProperty, PopupAnimation.Fade);
        var drop = new FrameworkElementFactory(typeof(Border));
        drop.SetValue(Border.BackgroundProperty, Brush(P.Surface));
        drop.SetValue(Border.BorderBrushProperty, Brush(P.Stroke));
        drop.SetValue(Border.BorderThicknessProperty, new Thickness(1));
        drop.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
        drop.SetValue(Border.PaddingProperty, new Thickness(4));
        drop.SetValue(FrameworkElement.MarginProperty, new Thickness(0, 4, 0, 0));
        drop.SetValue(FrameworkElement.MaxHeightProperty, 360.0);
        drop.SetBinding(FrameworkElement.MinWidthProperty, Parent(nameof(FrameworkElement.ActualWidth)));
        var dropScroll = new FrameworkElementFactory(typeof(ScrollViewer));
        dropScroll.SetValue(ScrollViewer.VerticalScrollBarVisibilityProperty, ScrollBarVisibility.Auto);
        dropScroll.AppendChild(new FrameworkElementFactory(typeof(ItemsPresenter)));
        drop.AppendChild(dropScroll); popup.AppendChild(drop);
        root.AppendChild(toggle); root.AppendChild(focusRing); root.AppendChild(selection); root.AppendChild(popup);
        var template = new ControlTemplate(typeof(ComboBox)) { VisualTree = root };
        var focus = new Trigger { Property = UIElement.IsKeyboardFocusWithinProperty, Value = true }; focus.Setters.Add(new Setter(Border.BorderBrushProperty, Brush(P.Accent), "ring")); template.Triggers.Add(focus);
        var disabled = new Trigger { Property = UIElement.IsEnabledProperty, Value = false }; disabled.Setters.Add(new Setter(UIElement.OpacityProperty, 0.45)); template.Triggers.Add(disabled);
        var combo = new Style(typeof(ComboBox));
        combo.Setters.Add(new Setter(Control.TemplateProperty, template));
        combo.Setters.Add(new Setter(Control.ForegroundProperty, Brush(P.Text)));
        combo.Setters.Add(new Setter(FrameworkElement.MinHeightProperty, 34.0));
        combo.Setters.Add(new Setter(FrameworkElement.CursorProperty, Cursors.Hand));
        combo.Setters.Add(new Setter(FrameworkElement.FocusVisualStyleProperty, null));
        resources[typeof(ComboBox)] = combo;

        var itemBg = new FrameworkElementFactory(typeof(Border), "bg");
        itemBg.SetValue(Border.CornerRadiusProperty, new CornerRadius(4));
        itemBg.SetValue(Border.BackgroundProperty, Brushes.Transparent);
        itemBg.SetValue(Border.PaddingProperty, new Thickness(10, 6, 10, 7));
        itemBg.AppendChild(new FrameworkElementFactory(typeof(ContentPresenter)));
        var itemTemplate = new ControlTemplate(typeof(ComboBoxItem)) { VisualTree = itemBg };
        var selected = new Trigger { Property = ComboBoxItem.IsSelectedProperty, Value = true }; selected.Setters.Add(new Setter(Border.BackgroundProperty, Brush(WithAlpha(P.Accent, 48)), "bg")); itemTemplate.Triggers.Add(selected);
        var hot = new Trigger { Property = ComboBoxItem.IsHighlightedProperty, Value = true }; hot.Setters.Add(new Setter(Border.BackgroundProperty, Brush(P.Hover), "bg")); itemTemplate.Triggers.Add(hot);
        var item = new Style(typeof(ComboBoxItem));
        item.Setters.Add(new Setter(Control.TemplateProperty, itemTemplate));
        item.Setters.Add(new Setter(Control.ForegroundProperty, Brush(P.Text)));
        resources[typeof(ComboBoxItem)] = item;

        // Thin rounded scrollbars in the palette (the default Aero scrollbar is a light-grey slab in dark mode).
        ThemedTrack.ThumbBrush = Brush(WithAlpha(P.Muted, 150)); ThemedTrack.ThumbHoverBrush = Brush(P.Muted);
        foreach (var orientation in new[] { Orientation.Vertical, Orientation.Horizontal })
        {
            var trackRoot = new FrameworkElementFactory(typeof(Border));
            trackRoot.SetValue(Border.BackgroundProperty, Brushes.Transparent);
            var part = new FrameworkElementFactory(typeof(ThemedTrack), "PART_Track");
            part.SetValue(Track.OrientationProperty, orientation);
            part.SetValue(Track.IsDirectionReversedProperty, orientation == Orientation.Vertical);
            part.SetBinding(RangeBase.MinimumProperty, Parent(nameof(ScrollBar.Minimum)));
            part.SetBinding(RangeBase.MaximumProperty, Parent(nameof(ScrollBar.Maximum)));
            part.SetBinding(Track.ViewportSizeProperty, Parent(nameof(ScrollBar.ViewportSize)));
            part.SetBinding(RangeBase.ValueProperty, Parent(nameof(ScrollBar.Value), System.Windows.Data.BindingMode.TwoWay));
            trackRoot.AppendChild(part);
            var barTemplate = new ControlTemplate(typeof(ScrollBar)) { VisualTree = trackRoot };
            var t = new Trigger { Property = ScrollBar.OrientationProperty, Value = orientation };
            t.Setters.Add(new Setter(Control.TemplateProperty, barTemplate));
            t.Setters.Add(new Setter(orientation == Orientation.Vertical ? FrameworkElement.WidthProperty : FrameworkElement.HeightProperty, 10.0));
            t.Setters.Add(new Setter(orientation == Orientation.Vertical ? FrameworkElement.MinWidthProperty : FrameworkElement.MinHeightProperty, 10.0));
            scrollTriggers.Add(t);
        }
        var bar = new Style(typeof(ScrollBar));
        bar.Setters.Add(new Setter(Control.BackgroundProperty, Brushes.Transparent));
        foreach (var t in scrollTriggers) bar.Triggers.Add(t);
        scrollTriggers.Clear();
        resources[typeof(ScrollBar)] = bar;

        // Slider: a thin rail and a round accent thumb (the default is a light-grey Aero thumb that glares in dark mode).
        ThemedTrack.SliderThumbBrush = Brush(P.Accent); ThemedTrack.SliderThumbBorder = Brush(P.Surface);
        var sliderRoot = new FrameworkElementFactory(typeof(Grid));
        sliderRoot.SetValue(Panel.BackgroundProperty, Brushes.Transparent);
        var rail = new FrameworkElementFactory(typeof(Border), "rail");
        rail.SetValue(FrameworkElement.HeightProperty, 4.0);
        rail.SetValue(Border.CornerRadiusProperty, new CornerRadius(2));
        rail.SetValue(Border.BackgroundProperty, Brush(P.Stroke));
        rail.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        rail.SetValue(FrameworkElement.MarginProperty, new Thickness(8, 0, 8, 0));
        var sliderTrack = new FrameworkElementFactory(typeof(SliderTrack), "PART_Track");
        sliderTrack.SetBinding(RangeBase.MinimumProperty, Parent(nameof(Slider.Minimum)));
        sliderTrack.SetBinding(RangeBase.MaximumProperty, Parent(nameof(Slider.Maximum)));
        sliderTrack.SetBinding(RangeBase.ValueProperty, Parent(nameof(Slider.Value), System.Windows.Data.BindingMode.TwoWay));
        sliderRoot.AppendChild(rail); sliderRoot.AppendChild(sliderTrack);
        var sliderTemplate = new ControlTemplate(typeof(Slider)) { VisualTree = sliderRoot };
        var sliderFocus = new Trigger { Property = UIElement.IsKeyboardFocusedProperty, Value = true }; // visible keyboard focus
        sliderFocus.Setters.Add(new Setter(Border.BackgroundProperty, Brush(WithAlpha(P.Accent, 140)), "rail")); sliderTemplate.Triggers.Add(sliderFocus);
        var sliderOff = new Trigger { Property = UIElement.IsEnabledProperty, Value = false }; sliderOff.Setters.Add(new Setter(UIElement.OpacityProperty, 0.45)); sliderTemplate.Triggers.Add(sliderOff);
        var sliderStyle = new Style(typeof(Slider));
        sliderStyle.Setters.Add(new Setter(Control.TemplateProperty, sliderTemplate));
        sliderStyle.Setters.Add(new Setter(FrameworkElement.MinHeightProperty, 24.0));
        sliderStyle.Setters.Add(new Setter(FrameworkElement.FocusVisualStyleProperty, null));
        resources[typeof(Slider)] = sliderStyle;
    }

    readonly List<Trigger> scrollTriggers = new();

    Style ToggleSwitchStyle()
    {
        var style = new Style(typeof(CheckBox));
        var root = new FrameworkElementFactory(typeof(DockPanel));
        root.SetValue(Panel.BackgroundProperty, Brushes.Transparent);
        var track = new FrameworkElementFactory(typeof(Border), "track");
        track.SetValue(FrameworkElement.WidthProperty, 40.0); track.SetValue(FrameworkElement.HeightProperty, 20.0);
        track.SetValue(Border.CornerRadiusProperty, new CornerRadius(10));
        track.SetValue(Border.BorderThicknessProperty, new Thickness(1));
        track.SetValue(Border.BorderBrushProperty, Brush(P.Muted));
        track.SetValue(Border.BackgroundProperty, Brushes.Transparent);
        track.SetValue(DockPanel.DockProperty, Dock.Right);
        track.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        track.SetValue(FrameworkElement.MarginProperty, new Thickness(16, 0, 0, 0));
        var thumb = new FrameworkElementFactory(typeof(Ellipse), "thumb");
        thumb.SetValue(FrameworkElement.WidthProperty, 12.0); thumb.SetValue(FrameworkElement.HeightProperty, 12.0);
        thumb.SetValue(Shape.FillProperty, Brush(P.Muted));
        thumb.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Left);
        thumb.SetValue(FrameworkElement.MarginProperty, new Thickness(4, 0, 4, 0));
        track.AppendChild(thumb);
        var presenter = new FrameworkElementFactory(typeof(ContentPresenter));
        presenter.SetValue(FrameworkElement.VerticalAlignmentProperty, VerticalAlignment.Center);
        root.AppendChild(track); root.AppendChild(presenter);
        var template = new ControlTemplate(typeof(CheckBox)) { VisualTree = root };
        var on = new Trigger { Property = ToggleButton.IsCheckedProperty, Value = true };
        on.Setters.Add(new Setter(Border.BackgroundProperty, Brush(P.Accent), "track"));
        on.Setters.Add(new Setter(Border.BorderBrushProperty, Brush(P.Accent), "track"));
        on.Setters.Add(new Setter(Shape.FillProperty, Brush(P.OnAccent), "thumb"));
        on.Setters.Add(new Setter(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Right, "thumb"));
        template.Triggers.Add(on);
        var focus = new Trigger { Property = UIElement.IsKeyboardFocusedProperty, Value = true }; focus.Setters.Add(new Setter(Border.BorderThicknessProperty, new Thickness(2), "track")); focus.Setters.Add(new Setter(Border.BorderBrushProperty, Brush(P.Text), "track")); template.Triggers.Add(focus);
        var disabled = new Trigger { Property = UIElement.IsEnabledProperty, Value = false }; disabled.Setters.Add(new Setter(UIElement.OpacityProperty, 0.45)); template.Triggers.Add(disabled);
        style.Setters.Add(new Setter(Control.TemplateProperty, template));
        style.Setters.Add(new Setter(Control.ForegroundProperty, Brush(P.Text)));
        style.Setters.Add(new Setter(FrameworkElement.CursorProperty, Cursors.Hand));
        style.Setters.Add(new Setter(FrameworkElement.FocusVisualStyleProperty, null));
        return style;
    }

    Style NavigationStyle()
    {
        var style = new Style(typeof(ListBoxItem));
        var root = new FrameworkElementFactory(typeof(Grid));
        var bg = new FrameworkElementFactory(typeof(Border), "bg");
        bg.SetValue(Border.CornerRadiusProperty, new CornerRadius(6));
        bg.SetValue(Border.BackgroundProperty, Brushes.Transparent);
        var indicator = new FrameworkElementFactory(typeof(Border), "indicator");
        indicator.SetValue(FrameworkElement.WidthProperty, 3.0); indicator.SetValue(FrameworkElement.HeightProperty, 16.0);
        indicator.SetValue(Border.CornerRadiusProperty, new CornerRadius(1.5));
        indicator.SetValue(Border.BackgroundProperty, Brush(P.Accent));
        indicator.SetValue(FrameworkElement.HorizontalAlignmentProperty, HorizontalAlignment.Left);
        indicator.SetValue(UIElement.VisibilityProperty, Visibility.Hidden);
        var presenter = new FrameworkElementFactory(typeof(ContentPresenter));
        presenter.SetValue(FrameworkElement.MarginProperty, new Thickness(14, 9, 10, 9));
        root.AppendChild(bg); root.AppendChild(indicator); root.AppendChild(presenter);
        var template = new ControlTemplate(typeof(ListBoxItem)) { VisualTree = root };
        var over = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true }; over.Setters.Add(new Setter(Border.BackgroundProperty, Brush(P.Hover), "bg")); template.Triggers.Add(over);
        var selected = new Trigger { Property = ListBoxItem.IsSelectedProperty, Value = true };
        selected.Setters.Add(new Setter(Border.BackgroundProperty, Brush(P.Dark ? WithAlpha(Colors.White, 18) : WithAlpha(Colors.Black, 10)), "bg"));
        selected.Setters.Add(new Setter(UIElement.VisibilityProperty, Visibility.Visible, "indicator"));
        template.Triggers.Add(selected);
        var focus = new Trigger { Property = UIElement.IsKeyboardFocusedProperty, Value = true }; focus.Setters.Add(new Setter(Border.BorderBrushProperty, Brush(P.Text), "bg")); focus.Setters.Add(new Setter(Border.BorderThicknessProperty, new Thickness(1.5), "bg")); template.Triggers.Add(focus);
        style.Setters.Add(new Setter(Control.TemplateProperty, template));
        style.Setters.Add(new Setter(FrameworkElement.MarginProperty, new Thickness(0, 1, 0, 1)));
        style.Setters.Add(new Setter(FrameworkElement.CursorProperty, Cursors.Hand));
        style.Setters.Add(new Setter(FrameworkElement.FocusVisualStyleProperty, null));
        return style;
    }

    static FrameworkElement NavContent(string glyph, string text)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        row.Children.Add(new TextBlock { Text = glyph, FontFamily = new FontFamily(IconFont), FontSize = 16, Width = 28, VerticalAlignment = VerticalAlignment.Center });
        row.Children.Add(new TextBlock { Text = text, FontSize = 14, VerticalAlignment = VerticalAlignment.Center });
        System.Windows.Automation.AutomationProperties.SetName(row, text);
        return row;
    }

    // ------------------------------------------------------------ content builders

    Panel Target(Panel? parent) => parent ?? content;

    /// <summary>A rounded surface panel; returns its body.</summary>
    StackPanel Card(Panel? parent = null, string? title = null, string? subtitle = null, Color? accent = null)
    {
        var body = new StackPanel();
        var border = new Border { Background = Brush(P.Surface), BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(8), Padding = new Thickness(20, 18, 20, 18), Margin = new Thickness(0, 0, 0, 14), Child = body };
        if (accent is { } a) { border.BorderThickness = new Thickness(4, 1, 1, 1); border.BorderBrush = Brush(a); }
        if (title is not null) body.Children.Add(new TextBlock { Text = title, FontSize = 16, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 0, 0, subtitle is null ? 12 : 2), TextWrapping = TextWrapping.Wrap });
        if (subtitle is not null) body.Children.Add(new TextBlock { Text = subtitle, Foreground = Brush(P.Muted), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 14), LineHeight = 20 });
        Target(parent).Children.Add(border);
        return body;
    }

    TextBlock Section(string title, Panel? parent = null)
    {
        var t = new TextBlock { Text = title, FontSize = 18, FontWeight = FontWeights.SemiBold, Margin = new Thickness(0, 14, 0, 10) };
        Target(parent).Children.Add(t); return t;
    }

    TextBlock Muted(string text, Panel? parent = null, double size = 13)
    {
        var t = new TextBlock { Text = text, Foreground = Brush(P.Muted), TextWrapping = TextWrapping.Wrap, FontSize = size, LineHeight = size * 1.5, Margin = new Thickness(0, 0, 0, 10) };
        Target(parent).Children.Add(t); return t;
    }

    TextBlock Text(string text, double size = 14, Panel? parent = null)
    {
        var t = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap, FontSize = size, Margin = new Thickness(0, 0, 0, 12), LineHeight = size * 1.5 };
        if (size >= 18) t.FontWeight = FontWeights.SemiBold;
        Target(parent).Children.Add(t); return t;
    }

    Button Action(string label, Action action, Panel? parent = null, ButtonKind kind = ButtonKind.Secondary)
    {
        var button = new Button { Content = label, Style = buttonStyles.GetValueOrDefault(kind), Margin = new Thickness(0, 0, 8, 8), HorizontalAlignment = HorizontalAlignment.Left };
        button.Click += (_, _) => { try { action(); } catch (Exception ex) { SetStatus("Action failed: " + ex.GetType().Name + ". Check configuration and retry."); } };
        Target(parent).Children.Add(button); return button;
    }

    WrapPanel Row(Panel? parent = null) { var row = new WrapPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 2, 0, 6) }; Target(parent).Children.Add(row); return row; }

    CheckBox Toggle(string label, bool value, Action<bool> change, Panel? parent = null, string? description = null)
    {
        var c = new CheckBox { IsChecked = value, Style = toggleStyle, Margin = new Thickness(0, 4, 0, 10), HorizontalAlignment = HorizontalAlignment.Stretch };
        if (description is null) c.Content = new TextBlock { Text = label, TextWrapping = TextWrapping.Wrap };
        else
        {
            var stack = new StackPanel();
            stack.Children.Add(new TextBlock { Text = label, TextWrapping = TextWrapping.Wrap });
            stack.Children.Add(new TextBlock { Text = description, TextWrapping = TextWrapping.Wrap, Foreground = Brush(P.Muted), FontSize = 12.5, Margin = new Thickness(0, 2, 0, 0) });
            c.Content = stack;
        }
        System.Windows.Automation.AutomationProperties.SetName(c, label);
        c.Click += (_, _) => change(c.IsChecked == true);
        Target(parent).Children.Add(c); return c;
    }

    ComboBox Choice<T>(IEnumerable<T> values, T selected, Action<T> changed, Panel? parent = null, string? label = null)
    {
        if (label is not null) Target(parent).Children.Add(new TextBlock { Text = label, Margin = new Thickness(0, 4, 0, 5) });
        var box = new ComboBox { MinWidth = 200, MaxWidth = 460, HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 0, 8, 10), Padding = new Thickness(8, 6, 8, 6), ItemsSource = values.ToArray(), SelectedItem = selected };
        if (label is not null) System.Windows.Automation.AutomationProperties.SetName(box, label);
        box.SelectionChanged += (_, _) => { if (box.SelectedItem is T value) changed(value); };
        Target(parent).Children.Add(box); return box;
    }

    TextBox Field(string label, string value, Panel? parent = null)
    {
        var panel = Target(parent); panel.Children.Add(new TextBlock { Text = label, Margin = new Thickness(0, 4, 0, 5) });
        var field = new TextBox { Text = value, Padding = new Thickness(8, 6, 8, 6), Margin = new Thickness(0, 0, 0, 10), MaxLength = 128, MinWidth = 200, MaxWidth = 460, HorizontalAlignment = HorizontalAlignment.Left, BorderBrush = Brush(P.Stroke) };
        System.Windows.Automation.AutomationProperties.SetName(field, label);
        panel.Children.Add(field); return field;
    }

    Slider SliderRow(string label, double min, double max, double value, double step, Func<double, string> format, Action<double> changed, Panel? parent = null)
    {
        var panel = Target(parent);
        var head = new DockPanel { Margin = new Thickness(0, 4, 0, 2) };
        var valueText = new TextBlock { Text = format(value), Foreground = Brush(P.Muted) }; DockPanel.SetDock(valueText, Dock.Right);
        head.Children.Add(valueText); head.Children.Add(new TextBlock { Text = label });
        var slider = new Slider { Minimum = min, Maximum = max, Value = Math.Clamp(value, min, max), SmallChange = step, LargeChange = step * 5, TickFrequency = step, IsSnapToTickEnabled = true, Margin = new Thickness(0, 0, 0, 12), Foreground = Brush(P.Accent) };
        System.Windows.Automation.AutomationProperties.SetName(slider, label);
        slider.ValueChanged += (_, e) => { valueText.Text = format(e.NewValue); changed(e.NewValue); };
        var cap = new Grid(); cap.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star), MaxWidth = 460 }); cap.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var stack = new StackPanel(); stack.Children.Add(head); stack.Children.Add(slider); cap.Children.Add(stack);
        panel.Children.Add(cap); return slider;
    }

    static Ellipse Dot(Color color, double size = 10) => new() { Width = size, Height = size, Fill = Brush(color), VerticalAlignment = VerticalAlignment.Center };

    Border Pill(string text, Color color, out TextBlock label, out Ellipse dot)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal };
        dot = Dot(color, 8); dot.Margin = new Thickness(0, 0, 7, 0);
        label = new TextBlock { Text = text, FontSize = 12.5, VerticalAlignment = VerticalAlignment.Center };
        row.Children.Add(dot); row.Children.Add(label);
        return new Border { Child = row, CornerRadius = new CornerRadius(12), Padding = new Thickness(10, 4, 12, 5), Background = Brush(P.Surface), BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(1), VerticalAlignment = VerticalAlignment.Center };
    }

    /// <summary>Banner for warnings and fail-open messages.</summary>
    Border Banner(string text, Color tone, Panel? parent = null)
    {
        var b = new Border { Background = Brush(WithAlpha(tone, (byte)(P.Dark ? 38 : 24))), BorderBrush = Brush(WithAlpha(tone, 120)), BorderThickness = new Thickness(1), CornerRadius = new CornerRadius(6), Padding = new Thickness(14, 10, 14, 11), Margin = new Thickness(0, 0, 0, 14), Child = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap, LineHeight = 20 } };
        Target(parent).Children.Add(b); return b;
    }

    /// <summary>Two-column label/value grid used by Diagnostics and Overview.</summary>
    Grid KeyValues(Panel parent)
    {
        var g = new Grid { Margin = new Thickness(0, 0, 0, 4) };
        g.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(240) }); g.ColumnDefinitions.Add(new ColumnDefinition());
        parent.Children.Add(g); return g;
    }
    TextBlock KeyValue(Grid grid, string key, string value)
    {
        int r = grid.RowDefinitions.Count; grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        var k = new TextBlock { Text = key, Foreground = Brush(P.Muted), Margin = new Thickness(0, 3, 12, 3), TextWrapping = TextWrapping.Wrap };
        var v = new TextBlock { Text = value, Margin = new Thickness(0, 3, 0, 3), TextWrapping = TextWrapping.Wrap };
        Grid.SetRow(k, r); Grid.SetRow(v, r); Grid.SetColumn(v, 1); grid.Children.Add(k); grid.Children.Add(v); return v;
    }
    /// <summary>Key/value row whose value refreshes with the live UI tick.</summary>
    void LiveValue(Grid grid, string key, Func<string> value)
    {
        var v = KeyValue(grid, key, Safe(value));
        live.Add(() => { var text = Safe(value); if (v.Text != text) v.Text = text; });
    }
    static string Safe(Func<string> f) { try { return f(); } catch (Exception ex) { return "Unavailable (" + ex.GetType().Name + ")"; } }

    /// <summary>Draws a pointer preview the way the overlay renders it.</summary>
    FrameworkElement PointerPreview(UserProfile p, double box = 72)
    {
        var canvas = new Canvas { Width = box, Height = box, ClipToBounds = true, Background = Brush(P.SurfaceAlt) };
        var holder = new Border { Child = canvas, CornerRadius = new CornerRadius(8), BorderBrush = Brush(P.Stroke), BorderThickness = new Thickness(1), ClipToBounds = true, VerticalAlignment = VerticalAlignment.Top };
        var scale = Math.Clamp(p.CursorSize, 12, 96) / 26.0 * (box / 72.0);
        var color = (Color)ColorConverter.ConvertFromString(p.Color);
        var arrow = new Path
        {
            Data = Geometry.Parse("M0,0 L0,17 L4.3,13.1 L7.2,19.6 L10,18.4 L7.2,12 L12.6,12 Z"),
            Fill = Brush(color), Stroke = Brushes.White, StrokeThickness = 1.2, StrokeLineJoin = PenLineJoin.Round,
            RenderTransform = new ScaleTransform(Math.Min(scale * 1.3, 3), Math.Min(scale * 1.3, 3)),
            Opacity = p.ShowCursor ? 1 : 0.3,
        };
        Canvas.SetLeft(arrow, 12); Canvas.SetTop(arrow, 10); canvas.Children.Add(arrow);
        return holder;
    }

    static string Ago(DateTimeOffset? time)
    {
        if (time is null) return "not seen yet";
        var s = (DateTimeOffset.UtcNow - time.Value).TotalSeconds;
        return s < 2 ? "active now" : s < 60 ? $"{s:F0} s ago" : s < 3600 ? $"{s / 60:F0} min ago" : time.Value.ToLocalTime().ToString("g");
    }

    void KeyboardShortcut(Key key, ModifierKeys modifiers, Action action)
    {
        var command = new RoutedCommand(); CommandBindings.Add(new CommandBinding(command, (_, _) => action()));
        InputBindings.Add(new KeyBinding(command, key, modifiers));
    }
}


/// <summary>Scrollbar track whose thumb and page buttons are built in code (Track's parts are CLR properties, which
/// FrameworkElementFactory cannot set).</summary>
class ThemedTrack : System.Windows.Controls.Primitives.Track
{
    public static System.Windows.Media.Brush ThumbBrush = System.Windows.Media.Brushes.Gray, ThumbHoverBrush = System.Windows.Media.Brushes.DimGray;

    public static System.Windows.Media.Brush SliderThumbBrush = System.Windows.Media.Brushes.RoyalBlue, SliderThumbBorder = System.Windows.Media.Brushes.White;

    readonly bool slider;
    bool IsSlider => slider;

    static System.Windows.Controls.Primitives.Thumb SliderThumb()
    {
        var knob = new System.Windows.FrameworkElementFactory(typeof(System.Windows.Shapes.Ellipse), "knob");
        knob.SetValue(System.Windows.FrameworkElement.WidthProperty, 16.0); knob.SetValue(System.Windows.FrameworkElement.HeightProperty, 16.0);
        knob.SetValue(System.Windows.Shapes.Shape.FillProperty, SliderThumbBrush);
        knob.SetValue(System.Windows.Shapes.Shape.StrokeProperty, SliderThumbBorder);
        knob.SetValue(System.Windows.Shapes.Shape.StrokeThicknessProperty, 2.0);
        var template = new System.Windows.Controls.ControlTemplate(typeof(System.Windows.Controls.Primitives.Thumb)) { VisualTree = knob };
        var hover = new System.Windows.Trigger { Property = System.Windows.UIElement.IsMouseOverProperty, Value = true };
        hover.Setters.Add(new System.Windows.Setter(System.Windows.FrameworkElement.WidthProperty, 18.0, "knob"));
        hover.Setters.Add(new System.Windows.Setter(System.Windows.FrameworkElement.HeightProperty, 18.0, "knob"));
        template.Triggers.Add(hover);
        return new System.Windows.Controls.Primitives.Thumb { Template = template, Width = 18, Height = 18, Cursor = System.Windows.Input.Cursors.Hand };
    }

    public ThemedTrack() : this(false) { }

    protected ThemedTrack(bool slider)
    {
        this.slider = slider;
        var face = new System.Windows.FrameworkElementFactory(typeof(System.Windows.Controls.Border), "face");
        face.SetValue(System.Windows.Controls.Border.CornerRadiusProperty, new System.Windows.CornerRadius(4));
        face.SetValue(System.Windows.Controls.Border.BackgroundProperty, ThumbBrush);
        face.SetValue(System.Windows.FrameworkElement.MarginProperty, new System.Windows.Thickness(2));
        var thumbTemplate = new System.Windows.Controls.ControlTemplate(typeof(System.Windows.Controls.Primitives.Thumb)) { VisualTree = face };
        var hover = new System.Windows.Trigger { Property = System.Windows.UIElement.IsMouseOverProperty, Value = true };
        hover.Setters.Add(new System.Windows.Setter(System.Windows.Controls.Border.BackgroundProperty, ThumbHoverBrush, "face"));
        thumbTemplate.Triggers.Add(hover);
        var drag = new System.Windows.Trigger { Property = System.Windows.Controls.Primitives.Thumb.IsDraggingProperty, Value = true };
        drag.Setters.Add(new System.Windows.Setter(System.Windows.Controls.Border.BackgroundProperty, ThumbHoverBrush, "face"));
        thumbTemplate.Triggers.Add(drag);
        Thumb = slider ? SliderThumb() : new System.Windows.Controls.Primitives.Thumb { Template = thumbTemplate, MinHeight = 24, MinWidth = 24 };
        DecreaseRepeatButton = Page(true); IncreaseRepeatButton = Page(false);
    }

    System.Windows.Controls.Primitives.RepeatButton Page(bool decrease)
    {
        var blank = new System.Windows.FrameworkElementFactory(typeof(System.Windows.Controls.Border));
        blank.SetValue(System.Windows.Controls.Border.BackgroundProperty, System.Windows.Media.Brushes.Transparent);
        var button = new System.Windows.Controls.Primitives.RepeatButton { Template = new System.Windows.Controls.ControlTemplate(typeof(System.Windows.Controls.Primitives.RepeatButton)) { VisualTree = blank }, Focusable = false, IsTabStop = false };
        // Command is chosen once the orientation is known (template applied).
        Loaded += (_, _) => button.Command = IsSlider
            ? (decrease ? System.Windows.Controls.Slider.DecreaseLarge : System.Windows.Controls.Slider.IncreaseLarge)
            : Orientation == System.Windows.Controls.Orientation.Vertical
            ? (decrease ? System.Windows.Controls.Primitives.ScrollBar.PageUpCommand : System.Windows.Controls.Primitives.ScrollBar.PageDownCommand)
            : (decrease ? System.Windows.Controls.Primitives.ScrollBar.PageLeftCommand : System.Windows.Controls.Primitives.ScrollBar.PageRightCommand);
        return button;
    }
}

/// <summary>Slider variant: round accent thumb; page clicks use Slider.DecreaseLarge/IncreaseLarge.</summary>
sealed class SliderTrack : ThemedTrack { public SliderTrack() : base(true) { } }
