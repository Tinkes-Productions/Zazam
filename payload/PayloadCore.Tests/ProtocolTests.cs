using System.Text;
using Zazam.PayloadCore;

namespace Zazam.PayloadCore.Tests;

public class ProtocolTests
{
    /// <summary>Lines of a shared example file from crates/ipc/tests/vectors.</summary>
    private static string[] Vectors(string file)
    {
        string path = Path.Combine(AppContext.BaseDirectory, "vectors", file);
        string[] lines = File.ReadAllLines(path).Where(l => l.Trim().Length > 0).ToArray();
        Assert.NotEmpty(lines);
        return lines;
    }

    [Fact]
    public void ValidRequestsParse()
    {
        foreach (string line in Vectors("requests-valid.jsonl"))
        {
            var request = Protocol.ParseRequest(line);
            Assert.True(request.Seq > 0, line);
        }
    }

    [Fact]
    public void InvalidRequestsAreRefused()
    {
        foreach (string line in Vectors("requests-invalid.jsonl"))
        {
            var e = Assert.Throws<ProtocolException>(() => Protocol.ParseRequest(line));
            Assert.Equal(ErrorCodes.BadRequest, e.Code);
        }
    }

    [Fact]
    public void GetRequestFields()
    {
        var request = Protocol.ParseRequest(Vectors("requests-valid.jsonl")[1]);
        Assert.Equal(CommandKind.Get, request.Command);
        Assert.NotNull(request.Target);
        Assert.Equal("PlayerHealth", request.Target!.ClassName);
        Assert.Equal("health", request.Target.Path);
        Assert.Equal(Scope.LocalPlayer, request.Target.Scope);
    }

    [Fact]
    public void HelloRequestFields()
    {
        var request = Protocol.ParseRequest(Vectors("requests-valid.jsonl")[0]);
        Assert.Equal(CommandKind.Hello, request.Command);
        // Example tokens are all zeros, so secret scanners do not mistake them for keys.
        Assert.Equal(new string('0', Protocol.TokenLength), request.Token);
        Assert.Equal(Protocol.Version, request.ProtocolVersion);
    }

    [Fact]
    public void RepliesMatchTheSharedExamples()
    {
        // The Rust tests check that the app accepts every line of this file,
        // so the payload must produce exactly these lines.
        string[] expected = Vectors("replies-valid.jsonl");
        Assert.Equal(expected[0], Protocol.StatusReply(1, "0.1.0", "2022.3.21f1"));
        Assert.Equal(expected[1], Protocol.ValueReply(2, 100));
        Assert.Equal(expected[2], Protocol.ValueReply(3, 99.5f));
        Assert.Equal(expected[3], Protocol.ValueReply(4, 100.0f));
        Assert.Equal(expected[4], Protocol.ValueReply(5, true));
        Assert.Equal(expected[5], Protocol.OkReply(6));
        Assert.Equal(expected[6], Protocol.ErrorReply(7, ErrorCodes.MemberNotFound,
            "PlayerHealth has no field or property called \"helth\"."));
        Assert.Equal(expected[7], Protocol.ValueReply(8, 100, 3));
        Assert.Equal(expected[8], Protocol.WrittenReply(9, 1));
        Assert.Equal(expected[9], Protocol.WrittenReply(10, 4));
        var health = new NameMatch("health", 24, false);
        var maxHealth = new NameMatch("health", 21, true);
        var money = new NameMatch("money", 17, false);
        Assert.Equal(expected[10], Protocol.FoundReply(11, new[]
        {
            new FoundValue("PlayerHealth", "health", Scope.All, health, "int", 100L, 1),
            new FoundValue("PlayerHealth", "maxHealth", Scope.All, maxHealth, "int", 100L, 1),
            new FoundValue("StatsManager", "instance.runStats[currency]", Scope.Static, money, "int", null, 1),
        }));
        Assert.Equal(expected[11], Protocol.FoundReply(12, Array.Empty<FoundValue>()));
    }

    [Fact]
    public void RefillBelowIsAPercent()
    {
        string[] lines = Vectors("requests-valid.jsonl");
        var refill = Protocol.ParseRequest(lines[10]);
        Assert.Equal(CommandKind.Freeze, refill.Command);
        Assert.True(refill.KeepEach);
        Assert.Equal(25.0, refill.RefillBelow);
        Assert.Equal(0.0, Protocol.ParseRequest(lines[7]).RefillBelow);
        // Rust's serde lets these numbers through, so this check is C# only.
        foreach (string bad in new[] { "0", "100", "\"25\"", "true" })
        {
            Assert.Throws<ProtocolException>(() => Protocol.ParseRequest(
                "{\"seq\":1,\"cmd\":\"freeze\",\"target\":{\"class\":\"A\",\"path\":\"b\",\"scope\":\"all\"},\"value\":1,\"refillBelow\":" + bad + "}"));
        }
    }

    [Fact]
    public void DiscoverIsARequest()
    {
        string line = Vectors("requests-valid.jsonl").Last();
        Assert.Equal(CommandKind.Discover, Protocol.ParseRequest(line).Command);
    }

    [Fact]
    public void ALongFoundListIsCutToFitOneMessage()
    {
        var match = new NameMatch("money", 10, false);
        var many = Enumerable.Range(0, 2000)
            .Select(i => new FoundValue("SomeRatherLongClassName" + i, "someRatherLongPath.toAValue" + i, Scope.All, match, "float", 1.5f, 1))
            .ToList();
        string reply = Protocol.FoundReply(1, many);
        Assert.True(System.Text.Encoding.UTF8.GetByteCount(reply) <= Protocol.MaxMessageBytes);
        Assert.EndsWith("}]}", reply);
        var parsed = (Dictionary<string, object?>)JsonReader.Parse(reply)!;
        Assert.InRange(((List<object?>)parsed["found"]!).Count, 100, 1999);
    }

    [Fact]
    public void WriteRequestFields()
    {
        string[] lines = Vectors("requests-valid.jsonl");
        var set = Protocol.ParseRequest(lines[6]);
        Assert.Equal(CommandKind.Set, set.Command);
        Assert.Equal(5000L, set.Value);
        Assert.Null(set.Target!.LocalCheck);

        var freeze = Protocol.ParseRequest(lines[7]);
        Assert.Equal(CommandKind.Freeze, freeze.Command);
        Assert.Equal(100L, freeze.Value);
        Assert.Equal("photonView.IsMine", freeze.Target!.LocalCheck!.Path);
        Assert.Equal(true, freeze.Target.LocalCheck.EqualsValue);

        Assert.Equal(2.5, Protocol.ParseRequest(lines[8]).Value);

        var unfreeze = Protocol.ParseRequest(lines[9]);
        Assert.Equal(CommandKind.Unfreeze, unfreeze.Command);
        Assert.Null(unfreeze.Value);
        Assert.Equal(freeze.Target.Key, unfreeze.Target!.Key);
    }

    [Fact]
    public void UnfreezeTakesNoValue()
    {
        // Rust's serde lets unknown top-level fields through, so this check is C# only.
        Assert.Throws<ProtocolException>(() => Protocol.ParseRequest(
            "{\"seq\":1,\"cmd\":\"unfreeze\",\"target\":{\"class\":\"A\",\"path\":\"b\",\"scope\":\"all\"},\"value\":1}"));
    }

    [Fact]
    public void TargetKeysTellTargetsApart()
    {
        var plain = new Target("A", "b", Scope.LocalPlayer);
        var mine = new Target("A", "b", Scope.LocalPlayer, new LocalCheck("isMine", true));
        var notMine = new Target("A", "b", Scope.LocalPlayer, new LocalCheck("isMine", false));
        Assert.Equal(3, new[] { plain.Key, mine.Key, notMine.Key }.Distinct().Count());
        Assert.NotEqual(new Target("A", "b", Scope.All).Key, plain.Key);
    }

    [Fact]
    public void CountOfOneIsLeftOut()
    {
        Assert.Equal(Protocol.ValueReply(2, 100), Protocol.ValueReply(2, 100, 1));
        Assert.Throws<ArgumentOutOfRangeException>(() => Protocol.ValueReply(2, 100, 0));
    }

    [Fact]
    public void LongErrorMessagesAreCut()
    {
        string reply = Protocol.ErrorReply(1, ErrorCodes.Internal, new string('x', 5000));
        Assert.True(reply.Length < Protocol.MaxErrorMessageLength + 100);
    }

    [Fact]
    public void CutMessagesKeepSurrogatePairsWhole()
    {
        // The high half of the emoji lands exactly on the last kept character.
        string emoji = char.ConvertFromUtf32(0x1F600);
        string message = new string('x', Protocol.MaxErrorMessageLength - 1) + emoji;
        string reply = Protocol.ErrorReply(1, ErrorCodes.Internal, message);
        var parsed = (Dictionary<string, object?>)JsonReader.Parse(reply)!;
        var error = (Dictionary<string, object?>)parsed["error"]!;
        string kept = (string)error["message"]!;
        Assert.Equal(Protocol.MaxErrorMessageLength - 1, kept.Length);
        Assert.False(char.IsSurrogate(kept[^1]));
    }

    [Fact]
    public void TooLongRequestIsRefused()
    {
        string line = "{\"seq\":1,\"cmd\":\"status\",\"pad\":\"" + new string('x', Protocol.MaxMessageBytes) + "\"}";
        Assert.Throws<ProtocolException>(() => Protocol.ParseRequest(line));
    }

    [Fact]
    public void SeqIsFoundEvenInBadRequests()
    {
        Assert.Equal(9, Protocol.TryGetSeq("{\"seq\":9,\"cmd\":\"nope\"}"));
        Assert.Null(Protocol.TryGetSeq("garbage"));
        Assert.Null(Protocol.TryGetSeq("{\"seq\":-1}"));
    }

    [Fact]
    public void TokenComparison()
    {
        // Built in code rather than written out, so secret scanners stay quiet.
        string token = new string('a', Protocol.TokenLength);
        string lastDiffers = new string('a', Protocol.TokenLength - 1) + "b";
        string firstDiffers = "b" + new string('a', Protocol.TokenLength - 1);
        Assert.True(Protocol.TokensEqual(token, new string('a', Protocol.TokenLength)));
        Assert.False(Protocol.TokensEqual(token, lastDiffers));
        Assert.False(Protocol.TokensEqual(token, firstDiffers));
        Assert.False(Protocol.TokensEqual(token, "short"));
    }
}

public class LineReaderTests
{
    private static List<string> ReadAll(byte[] input, int max)
    {
        var reader = new LineReader(new MemoryStream(input), max);
        var lines = new List<string>();
        string? line;
        while ((line = reader.ReadLine()) != null)
        {
            lines.Add(line);
        }
        return lines;
    }

    [Fact]
    public void SplitsLines()
    {
        Assert.Equal(new[] { "ab", "cd", "" }, ReadAll(Encoding.UTF8.GetBytes("ab\r\ncd\n\n"), 10));
    }

    [Fact]
    public void LongLinesAcrossBufferBoundaries()
    {
        string longLine = new string('x', 10000);
        var lines = ReadAll(Encoding.UTF8.GetBytes(longLine + "\nok\n"), 10000);
        Assert.Equal(new[] { longLine, "ok" }, lines);
    }

    [Fact]
    public void TooLongLineIsRefused()
    {
        Assert.Throws<InvalidDataException>(() => ReadAll(Encoding.UTF8.GetBytes("abcde\n"), 4));
    }

    [Fact]
    public void CutOffLineIsRefused()
    {
        Assert.Throws<InvalidDataException>(() => ReadAll(Encoding.UTF8.GetBytes("abc"), 10));
    }

    [Fact]
    public void InvalidUtf8IsRefused()
    {
        Assert.Throws<InvalidDataException>(() => ReadAll(new byte[] { 0xff, 0xfe, (byte)'\n' }, 10));
    }
}
