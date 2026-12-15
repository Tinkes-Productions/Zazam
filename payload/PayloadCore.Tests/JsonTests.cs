using System.Text;
using Zazam.PayloadCore;

namespace Zazam.PayloadCore.Tests;

public class JsonTests
{
    [Fact]
    public void ParsesNestedObjects()
    {
        var obj = Assert.IsType<Dictionary<string, object?>>(
            JsonReader.Parse("""{"a":1,"b":[true,null,"x"],"c":{"d":-2.5e1}}"""));
        Assert.Equal(1L, obj["a"]);
        var list = Assert.IsType<List<object?>>(obj["b"]);
        Assert.Equal(new object?[] { true, null, "x" }, list);
        var inner = Assert.IsType<Dictionary<string, object?>>(obj["c"]);
        Assert.Equal(-25.0, inner["d"]);
    }

    [Theory]
    [InlineData("100", 100L)]
    [InlineData("-0", 0L)]
    [InlineData("9223372036854775807", long.MaxValue)]
    public void IntegersAreLongs(string text, long expected)
    {
        Assert.Equal(expected, JsonReader.Parse(text));
    }

    [Fact]
    public void NumbersWithPointAreDoubles()
    {
        Assert.Equal(100.0, JsonReader.Parse("100.0"));
        Assert.IsType<double>(JsonReader.Parse("1e3"));
    }

    [Fact]
    public void Escapes()
    {
        Assert.Equal("a\"b\\c/\n\u00e4\u0001", JsonReader.Parse("\"a\\\"b\\\\c\\/\\n\\u00e4\\u0001\""));
        // A surrogate pair written as two escapes becomes one character pair.
        Assert.Equal("\U0001F600", JsonReader.Parse("\"\\ud83d\\ude00\""));
    }

    [Theory]
    [InlineData("")]
    [InlineData("{")]
    [InlineData("{\"a\":1,}")]
    [InlineData("[1,]")]
    [InlineData("{\"a\":1} x")]
    [InlineData("{'a':1}")]
    [InlineData("01")]
    [InlineData("1.")]
    [InlineData(".5")]
    [InlineData("+1")]
    [InlineData("NaN")]
    [InlineData("tru")]
    [InlineData("\"tab\there\"")]
    [InlineData("\"\\x\"")]
    [InlineData("{\"a\":1,\"a\":2}")]
    [InlineData("9223372036854775808")]
    [InlineData("1e999")]
    [InlineData("// comment\n1")]
    public void RejectsInvalidJson(string text)
    {
        Assert.Throws<FormatException>(() => JsonReader.Parse(text));
    }

    [Fact]
    public void DepthIsLimited()
    {
        string ok = new string('[', JsonReader.MaxDepth) + new string(']', JsonReader.MaxDepth);
        JsonReader.Parse(ok);
        string tooDeep = "[" + ok + "]";
        Assert.Throws<FormatException>(() => JsonReader.Parse(tooDeep));
    }

    [Theory]
    [InlineData(100.0, "100.0")]
    [InlineData(99.5, "99.5")]
    [InlineData(-0.125, "-0.125")]
    [InlineData(1e300, "1E+300")]
    public void DoublesAlwaysLookLikeFloats(double value, string expected)
    {
        var sb = new StringBuilder();
        JsonWriter.WriteValue(sb, value);
        Assert.Equal(expected, sb.ToString());
        // Whatever is written must read back as the same double.
        Assert.Equal(value, JsonReader.Parse(sb.ToString()));
    }

    [Fact]
    public void FloatsUseTheirOwnShortestForm()
    {
        var sb = new StringBuilder();
        JsonWriter.WriteValue(sb, 0.1f);
        Assert.Equal("0.1", sb.ToString());
    }

    [Fact]
    public void NonFiniteNumbersAreNotWritten()
    {
        Assert.Throws<ArgumentException>(() => JsonWriter.WriteValue(new StringBuilder(), double.NaN));
        Assert.Throws<ArgumentException>(() => JsonWriter.WriteValue(new StringBuilder(), float.PositiveInfinity));
    }

    [Fact]
    public void WrittenStringsParseBack()
    {
        string original = "quote \" backslash \\ newline \n control \u0002 ä";
        var sb = new StringBuilder();
        JsonWriter.WriteString(sb, original);
        Assert.Equal(original, JsonReader.Parse(sb.ToString()));
    }
}
