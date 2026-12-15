using System.Diagnostics;
using System.Text.Json;
using Zazam.ClrReader;
using Zazam.PayloadCore;

namespace Zazam.ClrReader.Tests;

/// <summary>Starts the test game and reads it from outside, as the app does with a real game.</summary>
public sealed class ClrGameTests : IDisposable
{
    private readonly Process _game;
    private readonly ClrGame _reader;

    public ClrGameTests()
    {
        string here = AppContext.BaseDirectory;
        string config = here.Contains($"{Path.DirectorySeparatorChar}Release{Path.DirectorySeparatorChar}") ? "Release" : "Debug";
        string dll = Path.GetFullPath(Path.Combine(here, "..", "..", "..", "..", "ClrReader.TestGame", "bin", config, "net8.0", "TestGame.dll"));
        var start = new ProcessStartInfo("dotnet", $"\"{dll}\"")
        {
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            UseShellExecute = false,
        };
        _game = Process.Start(start)!;
        string? ready = _game.StandardOutput.ReadLine();
        Assert.StartsWith("ready", ready);
        _reader = ClrGame.Attach(_game.Id);
    }

    public void Dispose()
    {
        _reader.Dispose();
        try
        {
            _game.StandardInput.WriteLine();
            if (!_game.WaitForExit(5000))
            {
                _game.Kill();
            }
        }
        catch (InvalidOperationException)
        {
        }
        _game.Dispose();
    }

    [Fact]
    public void FindsValuesByTheirNames()
    {
        var found = _reader.Find();
        FoundValue Get(string cls, string path) =>
            found.Single(f => f.ClassName == cls && f.Path == path);

        var health = Get("PlayerStats", "health");
        Assert.Equal("health", health.Kind);
        Assert.Equal(75L, health.Value);
        Assert.Equal(Scope.All, health.Scope);
        Assert.Equal(1, health.Count);

        Assert.Equal(6.5f, Get("PlayerStats", "movement.runSpeed").Value);
        Assert.Equal("run-speed", Get("PlayerStats", "movement.runSpeed").Kind);
        Assert.Equal(120L, Get("PlayerStats", "money.value").Value);
        Assert.Equal("money", Get("PlayerStats", "money.value").Kind);
        Assert.Equal(30L, Get("PlayerStats", "Ammo").Value);
        Assert.Equal("bool", Get("PlayerStats", "godMode").ValueType);

        var gold = Get("GameManager", "gold");
        Assert.Equal(Scope.Static, gold.Scope);
        Assert.Equal(1000L, gold.Value);

        // Enemies are left alone, as in Unity games.
        Assert.DoesNotContain(found, f => f.ClassName == "EnemyHealth");
        Assert.Equal(1.25f, Get("PlayerStats", "movement.jumpHeight").Value);
        Assert.DoesNotContain(found, f => f.Path == "maxLevel");
    }

    [Fact]
    public void ReadsStardewValleysReadonlyNetcodeValues()
    {
        var found = _reader.Find();
        // FarmerTeam.money is a readonly NetIntDelta; its number is in a
        // generic base class, declared after the target value.
        var money = found.Single(f => f.ClassName == "FarmerTeam" && f.Path == "money.value");
        Assert.Equal("money", money.Kind);
        Assert.Equal(500L, money.Value);
        // Money earned is a statistic, not money to spend.
        Assert.DoesNotContain(found, f => f.ClassName == "FarmerTeam" && f.Path.StartsWith("totalMoneyEarned", StringComparison.Ordinal));

        var place = Assert.Single(_reader.Places("FarmerTeam", "money.value", false));
        Assert.Equal("i32", place.Type);
    }

    [Fact]
    public void ListsAClassOnceAndManyObjectsOnlyForWhatEachKeeps()
    {
        var found = _reader.Find();
        // BuffManager holds the player, who is listed on his own.
        Assert.Contains(found, f => f.ClassName == "BuffManager" && f.Path == "gold");
        Assert.DoesNotContain(found, f => f.ClassName == "BuffManager" && f.Path.StartsWith("Player.", StringComparison.Ordinal));
        Assert.Contains(found, f => f.ClassName == "PlayerStats" && f.Path == "health");

        // Seventy guns: each one's ammo, not the gold they are worth.
        var ammo = found.Single(f => f.ClassName == "WeaponItem" && f.Path == "currentAmmo");
        Assert.Equal("ammo", ammo.Kind);
        Assert.Equal(70, ammo.Count);
        Assert.DoesNotContain(found, f => f.ClassName == "WeaponItem" && f.Path == "goldValue");
    }

    [Fact]
    public void TellsWhereACheatsValueIs()
    {
        var health = Assert.Single(_reader.Places("PlayerStats", "health", false));
        Assert.Equal("i32", health.Type);
        Assert.NotEqual(0UL, health.Owner);
        Assert.NotEqual(0UL, health.MethodTable);
        Assert.InRange(health.Address, health.Owner + 8, health.Owner + 256);

        var money = Assert.Single(_reader.Places("PlayerStats", "money.value", false));
        Assert.NotEqual(health.Owner, money.Owner);

        var speed = Assert.Single(_reader.Places("PlayerStats", "movement.runSpeed", false));
        Assert.Equal("f32", speed.Type);
        Assert.Equal(health.Owner, speed.Owner);

        Assert.Equal(3, _reader.Places("EnemyHealth", "health", false).Count);

        var gold = Assert.Single(_reader.Places("GameManager", "gold", true));
        Assert.Equal("i64", gold.Type);
        Assert.Equal(0UL, gold.Owner);
    }

    [Fact]
    public void AnswersRequestsAsJson()
    {
        using var places = JsonDocument.Parse(Program.Answer(_reader,
            "{\"cmd\":\"places\",\"class\":\"PlayerStats\",\"path\":\"stamina\",\"scope\":\"all\"}"));
        Assert.True(places.RootElement.GetProperty("ok").GetBoolean());
        Assert.Equal("f32", places.RootElement.GetProperty("places")[0].GetProperty("type").GetString());

        using var missing = JsonDocument.Parse(Program.Answer(_reader,
            "{\"cmd\":\"places\",\"class\":\"Nobody\",\"path\":\"x\",\"scope\":\"all\"}"));
        Assert.False(missing.RootElement.GetProperty("ok").GetBoolean());
        Assert.Contains("no class called Nobody", missing.RootElement.GetProperty("error").GetString());

        using var found = JsonDocument.Parse(Program.Answer(_reader, "{\"cmd\":\"find\"}"));
        Assert.True(found.RootElement.GetProperty("found").GetArrayLength() > 5);
    }
}
