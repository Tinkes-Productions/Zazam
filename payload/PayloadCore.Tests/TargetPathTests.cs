using Zazam.PayloadCore;

namespace Zazam.PayloadCore.Tests;

public class TargetPathTests
{
    [Fact]
    public void SingleMember()
    {
        var path = TargetPath.Parse("health");
        var segment = Assert.Single(path.Segments);
        Assert.Equal("health", segment.Member);
        Assert.Empty(segment.Indexes);
    }

    [Fact]
    public void NestedMembersAndIndexes()
    {
        var path = TargetPath.Parse("instance.runStats[currency].items[0][1]");
        Assert.Equal(new[] { "instance", "runStats", "items" }, path.Segments.Select(s => s.Member));

        var key = Assert.Single(path.Segments[1].Indexes);
        Assert.Equal("currency", key.Text);
        Assert.False(key.IsNumber);

        Assert.Equal(new[] { "0", "1" }, path.Segments[2].Indexes.Select(i => i.Text));
        Assert.All(path.Segments[2].Indexes, i => Assert.True(i.IsNumber));
    }

    [Fact]
    public void QuotedKeys()
    {
        var path = TargetPath.Parse("stats[\"gold coins\"].x[\"a\\\"b\\\\c\"][\"7\"]");
        Assert.Equal("gold coins", path.Segments[0].Indexes[0].Text);
        Assert.Equal("a\"b\\c", path.Segments[1].Indexes[0].Text);
        // A quoted number is always a key, never a list position.
        Assert.False(path.Segments[1].Indexes[1].IsNumber);
    }

    [Fact]
    public void BareKeysMayHaveDashes()
    {
        var index = TargetPath.Parse("mods[infinite-health]").Segments[0].Indexes[0];
        Assert.Equal("infinite-health", index.Text);
        Assert.False(index.IsNumber);
    }

    [Fact]
    public void NonAsciiNamesAreAllowed()
    {
        Assert.Equal("hälä", TargetPath.Parse("hälä").Segments[0].Member);
    }

    [Theory]
    [InlineData("")]
    [InlineData(".health")]
    [InlineData("health.")]
    [InlineData("a..b")]
    [InlineData("1health")]
    [InlineData("health[]")]
    [InlineData("health[0")]
    [InlineData("health[0]x")]
    [InlineData("health[\"open]")]
    [InlineData("health[\"\\n\"]")]
    [InlineData("health[a b]")]
    [InlineData("health()")]
    [InlineData("a b")]
    [InlineData("[0]")]
    public void RejectsBadPaths(string text)
    {
        var e = Assert.Throws<ProtocolException>(() => TargetPath.Parse(text));
        Assert.Equal(ErrorCodes.BadRequest, e.Code);
    }

    [Fact]
    public void ErrorsSayWhere()
    {
        var e = Assert.Throws<ProtocolException>(() => TargetPath.Parse("a.b c"));
        Assert.Contains("position 4", e.Message);
    }

    [Fact]
    public void SegmentCountIsLimited()
    {
        string ok = string.Join(".", Enumerable.Repeat("a", TargetPath.MaxSegments));
        Assert.Equal(TargetPath.MaxSegments, TargetPath.Parse(ok).Segments.Count);
        Assert.Throws<ProtocolException>(() => TargetPath.Parse(ok + ".a"));
    }
}
