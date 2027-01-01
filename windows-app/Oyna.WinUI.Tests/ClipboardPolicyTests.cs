using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class ClipboardPolicyTests
{
    [Fact]
    public void Only_new_local_tokens_count_and_pending_reads_expire()
    {
        var changes = new ClipboardPolicy();
        changes.Baseline(10, 100);
        Assert.False(changes.Observe(10, 110));
        Assert.True(changes.Observe(11, 120));
        int pending = changes.Generation;
        Assert.True(changes.Observe(12, 130));
        Assert.NotEqual(pending, changes.Generation);
        changes.Remember(13);
        Assert.False(changes.Observe(13, 140));
        Assert.Equal(130L, changes.ChangedAt);
        pending = changes.Generation;
        changes.Baseline(13, 150);
        Assert.NotEqual(pending, changes.Generation);
        Assert.False(changes.Observe(13, 160));
    }

    [Fact]
    public void Close_adds_formats_and_only_the_final_token_is_ours()
    {
        var changes = new ClipboardPolicy();
        changes.Baseline(10, 100);
        Assert.True(changes.TryBeginWrite(changes.Generation, 10, 10));
        Assert.False(changes.Observe(11, 110)); // EmptyClipboard
        Assert.False(changes.Observe(12, 120)); // SetClipboardData
        changes.FinishWrite(15, stillOwner: true); // CloseClipboard adds three
        Assert.False(changes.Observe(15, 130));
        Assert.Equal(100L, changes.ChangedAt);
        Assert.True(changes.Observe(16, 140));
    }

    [Fact]
    public void A_copy_that_wins_after_close_is_observed_once()
    {
        var changes = new ClipboardPolicy();
        changes.Baseline(10, 100);
        Assert.True(changes.TryBeginWrite(changes.Generation, 10, 10));
        Assert.False(changes.Observe(16, 110));
        changes.FinishWrite(16, stillOwner: false);
        Assert.True(changes.Observe(16, 120));
        Assert.False(changes.Observe(16, 130));
    }

    [Fact]
    public void Failed_set_suppresses_our_clear_and_a_pause_cancels_the_next_write()
    {
        var changes = new ClipboardPolicy();
        changes.Baseline(10, 100);
        Assert.True(changes.TryBeginWrite(changes.Generation, 10, 10));
        changes.FinishWrite(11, stillOwner: true);
        Assert.False(changes.Observe(11, 110));
        int generation = changes.Generation;
        Assert.True(changes.TryBeginWrite(generation, 11, 11));
        changes.Baseline(0, 120);
        Assert.NotEqual(generation, changes.Generation);
        changes.FinishWrite(11, stillOwner: false);
        changes.Baseline(11, 130);
        Assert.False(changes.TryBeginWrite(generation, 11, 11));
        Assert.True(changes.Observe(12, 140));
    }

    [Fact]
    public void Busy_retry_preserves_age_and_stops_after_two_more_rounds()
    {
        var changes = new ClipboardPolicy();
        Assert.True(changes.Observe(10, 100));
        int pending = changes.Generation;
        Assert.True(changes.Retry(pending, 1, 10, 180));
        Assert.True(changes.Retry(pending, 2, 10, 260));
        Assert.False(changes.Retry(pending, 3, 10, 340));
        Assert.Equal(100L, changes.ChangedAt);
    }

    [Fact]
    public void Retry_adopts_a_changed_token_but_never_reopens_our_write_or_baseline()
    {
        var changes = new ClipboardPolicy();
        Assert.True(changes.Observe(10, 100));
        int pending = changes.Generation;
        Assert.True(changes.Retry(pending, 1, 11, 180));
        Assert.Equal(11u, changes.Seen);
        Assert.False(changes.Retry(pending, 1, 11, 190));
        pending = changes.Generation;
        changes.Remember(12);
        Assert.False(changes.Retry(pending, 2, 12, 200));
        pending = changes.Generation;
        changes.Baseline(13, 210);
        Assert.False(changes.Retry(pending, 2, 13, 220));
    }

    [Fact]
    public void Each_gate_must_be_open()
    {
        Assert.True(ClipboardPolicy.Active(true, true, true, true));
        Assert.False(ClipboardPolicy.Active(false, true, true, true));
        Assert.False(ClipboardPolicy.Active(true, false, true, true));
        Assert.False(ClipboardPolicy.Active(true, true, false, true));
        Assert.False(ClipboardPolicy.Active(true, true, true, false));
    }

    [Fact]
    public void Missing_permission_or_unreadable_marker_blocks_text()
    {
        Assert.True(ClipboardPolicy.MayRead(false, 1, 1));
        Assert.False(ClipboardPolicy.MayRead(true, 1, 1));
        foreach (int? value in new int?[] { null, 0, 2 })
        {
            Assert.False(ClipboardPolicy.MayRead(false, value, 1));
            Assert.False(ClipboardPolicy.MayRead(false, 1, value));
        }
    }

    [Fact]
    public void Unknown_changed_or_truncated_tokens_never_match()
    {
        Assert.True(ClipboardPolicy.Matches(42, 42));
        Assert.False(ClipboardPolicy.Matches(0, 0));
        Assert.False(ClipboardPolicy.Matches(42, 43));
        Assert.False(ClipboardPolicy.Matches(0x100000001UL, 1));
    }

    [Fact]
    public void Only_complete_nonempty_unicode_text_within_the_byte_limit()
    {
        string exact = new('é', 32768);
        Assert.Equal(65536, ClipboardPolicy.Encode(exact + "\0")!.Length);
        Assert.Null(ClipboardPolicy.Encode(exact + "x\0"));
        Assert.Null(ClipboardPolicy.Encode("unterminated"));
        Assert.Null(ClipboardPolicy.Encode("\0"));
        Assert.Null(ClipboardPolicy.Encode("\uD800\0"));
    }
}
