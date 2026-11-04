using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace Oyna.WinUI;

/// <summary>
/// The four-slot emblem both screens show while adding a device. Shapes and
/// colours match the other platforms (oyna-core <c>Emblem</c>).
/// </summary>
internal static class Emblem
{
    private static readonly Color[] SlotColors =
    [
        Color.FromArgb(255, 0xF9, 0x73, 0x16),
        Color.FromArgb(255, 0xEA, 0xB3, 0x08),
        Color.FromArgb(255, 0x22, 0xC5, 0x5E),
        Color.FromArgb(255, 0x06, 0xB6, 0xD4),
        Color.FromArgb(255, 0x3B, 0x82, 0xF6),
        Color.FromArgb(255, 0xA8, 0x55, 0xF7),
        Color.FromArgb(255, 0xEC, 0x48, 0x99),
        Color.FromArgb(255, 0xEF, 0x44, 0x44),
    ];

    private static readonly string[] ShapeNames =
        ["circle", "square", "triangle", "diamond", "pentagon", "hexagon", "star", "plus"];

    private static readonly string[] ColorNames =
        ["orange", "yellow", "green", "cyan", "blue", "violet", "pink", "red"];

    /// <summary>Fills <paramref name="host"/> with four 54-px slots.</summary>
    internal static void Fill(Grid host, byte[] shapes, byte[] colors)
    {
        host.Children.Clear();
        host.ColumnDefinitions.Clear();
        for (var index = 0; index < 4 && index < shapes.Length && index < colors.Length; index++)
        {
            host.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var cell = new Viewbox
            {
                Width = 54,
                Height = 54,
                Child = MakeShape(shapes[index], colors[index]),
            };
            Grid.SetColumn(cell, index);
            host.Children.Add(cell);
        }
    }

    /// <summary>What a screen reader says for the emblem: "orange circle, blue star, …".</summary>
    internal static string Spoken(byte[] shapes, byte[] colors)
    {
        var parts = new List<string>();
        for (var index = 0; index < 4 && index < shapes.Length && index < colors.Length; index++)
        {
            parts.Add($"{ColorNames[colors[index] & 7]} {ShapeNames[shapes[index] & 7]}");
        }
        return string.Join(", ", parts);
    }

    private static Shape MakeShape(byte shape, byte color)
    {
        Shape element = (shape & 7) switch
        {
            0 => new Ellipse(),
            1 => new Rectangle(),
            2 => MakePolygon(12, 3, 22, 20, 2, 20),
            3 => MakePolygon(12, 2, 22, 12, 12, 22, 2, 12),
            4 => MakePolygon(12, 2, 22, 9.5, 18, 21, 6, 21, 2, 9.5),
            5 => MakePolygon(7, 3, 17, 3, 22, 12, 17, 21, 7, 21, 2, 12),
            6 => MakePolygon(12, 2, 15, 8.5, 22, 9.3, 16.7, 14.1, 18.2, 21.1, 12, 17.5,
                5.8, 21.1, 7.3, 14.1, 2, 9.3, 9, 8.5),
            _ => MakePolygon(9, 2, 15, 2, 15, 9, 22, 9, 22, 15, 15, 15, 15, 22, 9, 22,
                9, 15, 2, 15, 2, 9, 9, 9),
        };
        element.Fill = new SolidColorBrush(SlotColors[color & 7]);
        element.Stretch = Stretch.Uniform;
        // A bare Ellipse or Rectangle measures to zero inside a Viewbox; give
        // every slot the same 24x24 design box the polygons use.
        element.Width = 24;
        element.Height = 24;
        return element;
    }

    private static Polygon MakePolygon(params double[] points)
    {
        var polygon = new Polygon { Points = new PointCollection() };
        for (var index = 0; index + 1 < points.Length; index += 2)
        {
            polygon.Points.Add(new Windows.Foundation.Point(points[index], points[index + 1]));
        }
        return polygon;
    }
}
