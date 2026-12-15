using System.ComponentModel;
using System.Diagnostics;
using System.IO.Pipes;
using System.Reflection;
using System.Text;
using Zazam.PayloadCore;
using Zazam.PayloadCore.Tests.FakeGame;

namespace Zazam.PayloadCore.Tests;

internal static class Tokens
{
    // Low-entropy example tokens, so secret scanners stay quiet.
    public static readonly string Good = new string('0', Protocol.TokenLength);
    public static readonly string Other = new string('1', Protocol.TokenLength);

    public static string Hello(long seq, string token, int protocol = Protocol.Version) =>
        "{\"seq\":" + seq + ",\"cmd\":\"hello\",\"token\":\"" + token + "\",\"protocol\":" + protocol + "}";

    public const string GetHealth =
        "{\"seq\":2,\"cmd\":\"get\",\"target\":{\"class\":\"PlayerHealth\",\"path\":\"health\",\"scope\":\"all\"}}";
}

public class SessionTests
{
    private static Session NewSession(string? expected = null, FakeWorld? world = null)
    {
        var lookup = new TypeLookup(() => new[] { typeof(PlayerHealth).Assembly });
        var reader = new TargetReader(lookup, world ?? new FakeWorld().Add(new PlayerHealth { health = 64 }));
        return new Session(() => expected ?? Tokens.Good, reader, new GameChanges(reader), "0.1.0", "2022.3.67f1");
    }

    [Fact]
    public void HelloThenGet()
    {
        var session = NewSession();
        string hello = session.Handle(Tokens.Hello(1, Tokens.Good), out bool end);
        Assert.False(end);
        Assert.Equal("{\"seq\":1,\"ok\":true,\"status\":{\"protocol\":2,\"payloadVersion\":\"0.1.0\",\"unityVersion\":\"2022.3.67f1\"}}", hello);
        Assert.Equal("{\"seq\":2,\"ok\":true,\"value\":64}", session.Handle(Tokens.GetHealth, out end));
        Assert.False(end);
    }

    [Fact]
    public void UnloadPutsChangedValuesBack()
    {
        var player = new PlayerHealth { health = 64 };
        var session = NewSession(world: new FakeWorld().Add(player));
        session.Handle(Tokens.Hello(1, Tokens.Good), out _);
        Assert.Equal("{\"seq\":2,\"ok\":true,\"written\":1}", session.Handle(
            "{\"seq\":2,\"cmd\":\"freeze\",\"target\":{\"class\":\"PlayerHealth\",\"path\":\"health\",\"scope\":\"all\"},\"value\":100}", out _));
        Assert.Equal(100, player.health);
        session.Handle("{\"seq\":3,\"cmd\":\"unload\"}", out bool end);
        Assert.True(end);
        Assert.Equal(64, player.health);
    }

    [Fact]
    public void ALostConnectionPutsChangedValuesBack()
    {
        var player = new PlayerHealth { health = 64 };
        var session = NewSession(world: new FakeWorld().Add(player));
        session.Handle(Tokens.Hello(1, Tokens.Good), out _);
        session.Handle(
            "{\"seq\":2,\"cmd\":\"set\",\"target\":{\"class\":\"PlayerHealth\",\"path\":\"health\",\"scope\":\"all\"},\"value\":5}", out _);
        Assert.Equal(5, player.health);
        session.Closed();
        Assert.Equal(64, player.health);
    }

    [Fact]
    public void AnythingBeforeHelloEndsTheSession()
    {
        string reply = NewSession().Handle(Tokens.GetHealth, out bool end);
        Assert.True(end);
        Assert.Contains("\"unauthorized\"", reply);
    }

    [Fact]
    public void GarbageBeforeHelloEndsTheSession()
    {
        string reply = NewSession().Handle("not json", out bool end);
        Assert.True(end);
        Assert.StartsWith("{\"seq\":0,\"ok\":false,\"error\":{\"code\":\"bad-request\"", reply);
    }

    [Fact]
    public void WrongTokenEndsTheSession()
    {
        string reply = NewSession().Handle(Tokens.Hello(1, Tokens.Other), out bool end);
        Assert.True(end);
        Assert.Contains("\"unauthorized\"", reply);
    }

    [Fact]
    public void MissingTokenFileMeansNoEntry()
    {
        var lookup = new TypeLookup(() => Array.Empty<Assembly>());
        var reader = new TargetReader(lookup, new FakeWorld());
        var session = new Session(() => null, reader, new GameChanges(reader), "0.1.0", "x");
        Assert.Contains("\"unauthorized\"", session.Handle(Tokens.Hello(1, Tokens.Good), out bool end));
        Assert.True(end);
    }

    [Fact]
    public void OtherProtocolVersionIsRefused()
    {
        string reply = NewSession().Handle(Tokens.Hello(1, Tokens.Good, 1), out bool end);
        Assert.True(end);
        Assert.Contains("\"unsupported-protocol\"", reply);
    }

    [Fact]
    public void TokenIsTakenOnlyOnHello()
    {
        int taken = 0;
        var lookup = new TypeLookup(() => new[] { typeof(PlayerHealth).Assembly });
        var reader = new TargetReader(lookup, new FakeWorld());
        var session = new Session(() => { taken++; return Tokens.Good; }, reader, new GameChanges(reader), "0.1.0", "x");
        session.Handle(Tokens.Hello(1, Tokens.Good), out _);
        session.Handle("{\"seq\":2,\"cmd\":\"status\"}", out _);
        Assert.Equal(1, taken);
    }

    [Fact]
    public void ErrorsAfterHelloKeepTheSession()
    {
        var session = NewSession(world: new FakeWorld());
        session.Handle(Tokens.Hello(1, Tokens.Good), out _);
        Assert.Contains("\"no-instance\"", session.Handle(Tokens.GetHealth, out bool end));
        Assert.False(end);
        Assert.Contains("\"bad-request\"", session.Handle("{\"seq\":3,\"cmd\":\"nope\"}", out end));
        Assert.False(end);
        Assert.Contains("\"bad-request\"", session.Handle(Tokens.Hello(4, Tokens.Good), out end));
        Assert.False(end);
    }

    [Fact]
    public void UnloadEndsTheSession()
    {
        var session = NewSession();
        session.Handle(Tokens.Hello(1, Tokens.Good), out _);
        Assert.Equal("{\"seq\":5,\"ok\":true}", session.Handle("{\"seq\":5,\"cmd\":\"unload\"}", out bool end));
        Assert.True(end);
    }
}

public class MainThreadQueueTests
{
    /// <summary>Runs <paramref name="body"/> on a pipe-like thread while this thread pumps.</summary>
    private static Exception? PumpWhile(MainThreadQueue queue, Action body)
    {
        Exception? error = null;
        var thread = new Thread(() =>
        {
            try { body(); }
            catch (Exception e) { error = e; }
        });
        thread.Start();
        var watch = Stopwatch.StartNew();
        while (thread.IsAlive && watch.ElapsedMilliseconds < 5000)
        {
            queue.Pump(8);
            Thread.Sleep(5);
        }
        Assert.True(thread.Join(1000));
        return error;
    }

    [Fact]
    public void WorkRunsOnThePumpingThread()
    {
        var queue = new MainThreadQueue();
        int mainThread = Environment.CurrentManagedThreadId;
        int ranOn = -1, result = 0;
        Assert.Null(PumpWhile(queue, () =>
            result = queue.Run(() => { ranOn = Environment.CurrentManagedThreadId; return 42; }, () => false)));
        Assert.Equal(42, result);
        Assert.Equal(mainThread, ranOn);
    }

    [Fact]
    public void ExceptionsReachTheWaiter()
    {
        var queue = new MainThreadQueue();
        var error = PumpWhile(queue, () => queue.Run<int>(() => throw new InvalidOperationException("boom"), () => false));
        Assert.IsType<InvalidOperationException>(error);
    }

    [Fact]
    public void StoppingGivesUpAndTheWorkNeverRuns()
    {
        var queue = new MainThreadQueue();
        bool ran = false;
        Assert.Throws<OperationCanceledException>(() => queue.Run(() => { ran = true; return 1; }, () => true));
        queue.Pump(8);
        Assert.False(ran);
    }
}

public class TokenFileTests : IDisposable
{
    private readonly string _dir = Path.Combine(Path.GetTempPath(), "zazam-test-" + Guid.NewGuid().ToString("N"));

    public TokenFileTests() => Directory.CreateDirectory(_dir);

    public void Dispose() => Directory.Delete(_dir, true);

    [Fact]
    public void TakeReadsAndDeletes()
    {
        File.WriteAllText(TokenFile.PathFor(_dir, 42), Tokens.Good + "\r\n");
        Assert.Equal(Tokens.Good, TokenFile.Take(_dir, 42));
        Assert.False(File.Exists(TokenFile.PathFor(_dir, 42)));
        Assert.Null(TokenFile.Take(_dir, 42));
    }

    [Fact]
    public void BadContentsAreIgnoredButDeleted()
    {
        File.WriteAllText(TokenFile.PathFor(_dir, 7), "not a token");
        Assert.Null(TokenFile.Take(_dir, 7));
        Assert.False(File.Exists(TokenFile.PathFor(_dir, 7)));

        File.WriteAllText(TokenFile.PathFor(_dir, 8), new string('0', 1000));
        Assert.Null(TokenFile.Take(_dir, 8));
    }

    [Fact]
    public void MissingFolderIsNotAnError()
    {
        Assert.Null(TokenFile.Take(Path.Combine(_dir, "nope"), 1));
    }

    [Fact]
    public void FindsTheTokenInAPackagesRedirectedFolder()
    {
        // %LOCALAPPDATA%\Packages\<package>\LocalCache\Local\Zazam\sessions
        Directory.CreateDirectory(Path.Combine(_dir, "Other_abc"));
        string redirected = Path.Combine(_dir, "Some.App_xyz", "LocalCache", "Local", "Zazam", "sessions");
        Directory.CreateDirectory(redirected);
        File.WriteAllText(TokenFile.PathFor(redirected, 99), Tokens.Good);

        Assert.Equal(Tokens.Good, TokenFile.TakeFromPackages(_dir, 99));
        Assert.False(File.Exists(TokenFile.PathFor(redirected, 99)));
        Assert.Null(TokenFile.TakeFromPackages(_dir, 99));
        Assert.Null(TokenFile.TakeFromPackages(Path.Combine(_dir, "nope"), 99));
    }

    [Fact]
    public void PathMatchesTheRustSide()
    {
        // Same layout as token_file_path in crates/ipc.
        Assert.Equal(Path.Combine("x", "1234.token"), TokenFile.PathFor("x", 1234));
    }
}

public class PipeServerTests
{
    private static string UniqueName() => "zazam-test-" + Guid.NewGuid().ToString("N");

    private static PipeServer.Handler Echo(List<string> log) => (string line, out bool end) =>
    {
        lock (log)
        {
            log.Add(line);
        }
        end = line == "bye";
        return "re:" + line;
    };

    private static (NamedPipeClientStream pipe, StreamReader reader, StreamWriter writer) Connect(string name)
    {
        var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut);
        pipe.Connect(5000);
        var reader = new StreamReader(pipe, new UTF8Encoding(false));
        var writer = new StreamWriter(pipe, new UTF8Encoding(false)) { AutoFlush = true, NewLine = "\n" };
        return (pipe, reader, writer);
    }

    [Fact]
    public void RepliesLineByLineAndServesTheNextConnection()
    {
        string name = UniqueName();
        var seen = new List<string>();
        using var server = new PipeServer(name, () => Echo(seen), _ => { });

        var (pipe, reader, writer) = Connect(name);
        writer.WriteLine("one");
        Assert.Equal("re:one", reader.ReadLine());
        writer.WriteLine("bye");
        Assert.Equal("re:bye", reader.ReadLine());
        Assert.Null(reader.ReadLine()); // the server hung up
        pipe.Dispose();

        // A new connection gets a new session on the same pipe.
        var (pipe2, reader2, writer2) = Connect(name);
        writer2.WriteLine("ä two");
        Assert.Equal("re:ä two", reader2.ReadLine());
        pipe2.Dispose();
    }

    [Fact]
    public void NoSecondPipeWithTheSameName()
    {
        string name = UniqueName();
        using var server = new PipeServer(name, () => Echo(new List<string>()), _ => { });
        Assert.Throws<Win32Exception>(() => new PipeServer(name, () => Echo(new List<string>()), _ => { }));
    }

    [Fact]
    public void TooLongLineGetsAnErrorAndAHangUp()
    {
        string name = UniqueName();
        var seen = new List<string>();
        using var server = new PipeServer(name, () => Echo(seen), _ => { });
        var (pipe, reader, writer) = Connect(name);
        writer.WriteLine(new string('x', Protocol.MaxMessageBytes + 1));
        string? reply = reader.ReadLine();
        Assert.NotNull(reply);
        Assert.Contains("\"bad-request\"", reply);
        Assert.Null(reader.ReadLine());
        Assert.Empty(seen);
        pipe.Dispose();
    }

    [Fact]
    public void DisposeIsQuickWhileAClientIsIdle()
    {
        string name = UniqueName();
        var server = new PipeServer(name, () => Echo(new List<string>()), _ => { });
        var (pipe, _, _) = Connect(name);
        var watch = Stopwatch.StartNew();
        server.Dispose();
        Assert.True(watch.ElapsedMilliseconds < 1500, "Dispose took " + watch.ElapsedMilliseconds + " ms");
        pipe.Dispose();
    }

    [Fact]
    public void DisposeIsQuickWithNoClient()
    {
        var server = new PipeServer(UniqueName(), () => Echo(new List<string>()), _ => { });
        var watch = Stopwatch.StartNew();
        server.Dispose();
        Assert.True(watch.ElapsedMilliseconds < 1500, "Dispose took " + watch.ElapsedMilliseconds + " ms");
    }
}
