using Xunit;

namespace Oyna.WinUI.Tests;

public class DropTests
{
    [Fact]
    public void The_grid_holds_the_average_colours_red_first()
    {
        // The left half is red, the right half blue.
        const int width = 64, height = 48;
        var pixels = new byte[width * height * 4];
        for (var at = 0; at < pixels.Length; at += 4)
        {
            pixels[at + ((at / 4 % width) < width / 2 ? 2 : 0)] = 200;
            pixels[at + 3] = 255;
        }
        var grid = DropPixels.Grid(pixels, width, height);
        Assert.Equal(16 * 16 * 3, grid.Length);
        Assert.Equal([200, 0, 0], grid[..3]);
        Assert.Equal([0, 0, 200], grid[^3..]);
        // And back, for the screen that gets it.
        var shown = DropPixels.FromGrid(grid);
        Assert.Equal([0, 0, 200, 255], shown[..4]);
        Assert.Equal([200, 0, 0, 255], shown[^4..]);
    }

    [Theory]
    [InlineData(1, 1)]
    [InlineData(3, 500)]
    [InlineData(500, 3)]
    public void A_picture_smaller_than_the_grid_still_fills_it(int width, int height)
    {
        var pixels = Enumerable.Repeat((byte)90, width * height * 4).ToArray();
        Assert.All(DropPixels.Grid(pixels, width, height), color => Assert.Equal(90, color));
    }

    [Fact]
    public void What_is_see_through_becomes_white()
    {
        byte[] pixels = [0, 0, 0, 0, 10, 20, 30, 128, 1, 2, 3, 255];
        DropPixels.OnWhite(pixels);
        Assert.Equal([255, 255, 255, 255, 137, 147, 157, 255, 1, 2, 3, 255], pixels);
    }

    [Theory]
    [InlineData(4000u, 3000u, 1600u, 1600u, 1200u)]
    [InlineData(300u, 200u, 1600u, 300u, 200u)]
    [InlineData(100_000u, 1u, 640u, 640u, 1u)]
    [InlineData(0u, 0u, 640u, 1u, 1u)]
    public void A_picture_keeps_its_shape(uint width, uint height, uint side, uint wide, uint high) =>
        Assert.Equal((wide, high), DropPixels.Fit(width, height, side));

    [Fact]
    public void The_other_screen_hears_what_kind_of_files_come()
    {
        Assert.Equal(DropContent.Photos, DropContent.Of([@"a\One.JPG", @"b\two.heic"]));
        Assert.Equal(DropContent.Videos, DropContent.Of(["clip.mp4"]));
        Assert.Equal(DropContent.Files, DropContent.Of(["One.jpg", "clip.mp4"]));
        Assert.Equal(DropContent.Files, DropContent.Of(["Notes.pdf"]));
        Assert.Equal(DropContent.Files, DropContent.Of(["no ending"]));
    }

    [Fact]
    public void ALongSlideClosesAnOpenCardAndStopsThere()
    {
        Assert.Equal(0, SwipePolicy.SameSide(-120, side: 1));
        Assert.Equal(40, SwipePolicy.SameSide(40, side: 1));
        Assert.Equal(0, SwipePolicy.SameSide(120, side: -1));
        Assert.Equal(-120, SwipePolicy.SameSide(-120, side: 0));
        // A small start the wrong way decides nothing.
        Assert.Equal(0, SwipePolicy.Side(0, 20));
        Assert.Equal(1, SwipePolicy.Side(0, 60));
        Assert.Equal(1, SwipePolicy.Side(1, -60));
    }

    [Fact]
    public void A_card_only_slides_to_a_side_with_something_behind_it()
    {
        Assert.Equal(0, SwipePolicy.Hold(300, start: 0, end: 2));
        Assert.Equal(-2 * SwipePolicy.ActionWidth, SwipePolicy.Hold(-900, start: 0, end: 2));
        Assert.Equal(SwipePolicy.ActionWidth, SwipePolicy.Hold(900, start: 1, end: 2));
    }

    [Fact]
    public void A_card_opens_past_halfway_or_with_a_flick()
    {
        const double open = 2 * SwipePolicy.ActionWidth;
        Assert.Equal(open, SwipePolicy.Rest(open * 0.6, 0, 2, 2));
        Assert.Equal(0, SwipePolicy.Rest(open * 0.4, 0, 2, 2));
        Assert.Equal(open, SwipePolicy.Rest(20, 900, 2, 2));
        Assert.Equal(-open, SwipePolicy.Rest(-20, -900, 2, 2));
        // Flicked back, even from wide open.
        Assert.Equal(0, SwipePolicy.Rest(open, -900, 2, 2));
        Assert.Equal(0, SwipePolicy.Rest(0, 900, 2, 0));
    }
}
