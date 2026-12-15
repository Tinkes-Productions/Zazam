using System.Reflection;
using Zazam.PayloadCore;
using Zazam.PayloadCore.Tests.FakeGame;

namespace Zazam.PayloadCore.Tests
{
    // Both change or read the test game's static values (GameRules.gravity):
    // not at the same time.
    [Collection("Game statics")]
    public class GameChangesTests
    {
        private static readonly IReadOnlyList<Assembly> TestAssembly = new[] { typeof(Avatar).Assembly };

        private static readonly LocalCheck IsMine = new LocalCheck("view.IsMine", true);

        private readonly FakeWorld _world = new FakeWorld();
        private readonly TargetReader _reader;
        private readonly GameChanges _changes;

        public GameChangesTests()
        {
            _reader = new TargetReader(new TypeLookup(() => TestAssembly), _world);
            _changes = new GameChanges(_reader);
            GameRules.gravity = 9.8f;
        }

        private static Target Avatars(string path, LocalCheck? check = null) =>
            new Target("Avatar", path, check == null ? Scope.All : Scope.LocalPlayer, check);

        private static Avatar NewAvatar(bool mine, int health = 100) =>
            new Avatar { health = health, view = new View { mine = mine } };

        private ProtocolException Fails(Action action, string code)
        {
            var e = Assert.Throws<ProtocolException>(action);
            Assert.Equal(code, e.Code);
            return e;
        }

        // ---- Writing values ----

        [Fact]
        public void SetWritesEveryInstanceAndRestoreAllPutsThemBack()
        {
            Avatar a = NewAvatar(true, 80), b = NewAvatar(false, 30);
            _world.Add(a).Add(b);
            Assert.Equal(2, _changes.Set(Avatars("health"), 500L));
            Assert.Equal(500, a.health);
            Assert.Equal(500, b.health);

            _changes.RestoreAll();
            Assert.Equal(80, a.health);
            Assert.Equal(30, b.health);
            Assert.Equal(0, _changes.Count);
        }

        [Fact]
        public void SecondSetKeepsTheFirstOriginal()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            _changes.Set(Avatars("health"), 1L);
            _changes.Set(Avatars("health"), 2L);
            _changes.RestoreAll();
            Assert.Equal(80, a.health);
        }

        [Fact]
        public void ValuesBecomeTheGamesType()
        {
            Avatar a = NewAvatar(true);
            _world.Add(a);
            _changes.Set(Avatars("speed"), 3L);
            Assert.Equal(3f, a.speed);
            _changes.Set(Avatars("speed"), 2.5);
            Assert.Equal(2.5f, a.speed);
            _changes.Set(Avatars("coins"), 7L);
            Assert.Equal((byte)7, a.coins);
            _changes.Set(Avatars("alive"), false);
            Assert.False(a.alive);
            _changes.Set(Avatars("stats[gold]"), 99L);
            Assert.Equal(99, a.stats["gold"]);
            _changes.Set(Avatars("items[1]"), 5L);
            Assert.Equal(5, a.items[1]);
            _changes.Set(Avatars("Shield"), 40L);
            Assert.Equal(40, a.Shield);

            _changes.RestoreAll();
            Assert.Equal(1f, a.speed);
            Assert.Equal((byte)0, a.coins);
            Assert.True(a.alive);
            Assert.Equal(10, a.stats["gold"]);
            Assert.Equal(2, a.items[1]);
            Assert.Equal(0, a.Shield);
        }

        [Fact]
        public void StructsOnThePathAreWrittenBack()
        {
            Avatar a = NewAvatar(true);
            _world.Add(a);
            _changes.Set(Avatars("position.y"), 12.5);
            Assert.Equal(12.5f, a.position.y);
            _changes.Set(Avatars("Spot.x"), 4L);
            Assert.Equal(4f, a.Spot.x);
            _changes.Set(Avatars("path[0].z"), 8L);
            Assert.Equal(8f, a.path[0].z);
            _changes.RestoreAll();
            Assert.Equal(2f, a.position.y);
            Assert.Equal(0f, a.Spot.x);
            Assert.Equal(3f, a.path[0].z);
        }

        [Fact]
        public void StaticTargetsWork()
        {
            var target = new Target("GameRules", "gravity", Scope.Static);
            Assert.Equal(1, _changes.Set(target, 1L));
            Assert.Equal(1f, GameRules.gravity);
            _changes.RestoreAll();
            Assert.Equal(9.8f, GameRules.gravity);
        }

        [Fact]
        public void WrongValuesAreRefused()
        {
            _world.Add(NewAvatar(true));
            Fails(() => _changes.Set(Avatars("health"), 2.5), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("health"), true), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("alive"), 1L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("coins"), 300L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("coins"), -1L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("speed"), 1e300), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("weapon"), 1L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(Avatars("name"), 1L), ErrorCodes.WrongType);
        }

        [Fact]
        public void ReadOnlyValuesAreRefused()
        {
            _world.Add(NewAvatar(true));
            Fails(() => _changes.Set(Avatars("MaxHealth"), 1L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(new Target("GameRules", "Version", Scope.Static), 1L), ErrorCodes.WrongType);
            Fails(() => _changes.Set(new Target("GameRules", "MaxPlayers", Scope.Static), 1L), ErrorCodes.WrongType);
        }

        [Fact]
        public void ASetterThatThrowsIsReported()
        {
            _world.Add(NewAvatar(true));
            Fails(() => _changes.Set(Avatars("Broken"), 1L), ErrorCodes.Internal);
        }

        [Fact]
        public void NothingToWriteIsNoInstance()
        {
            Fails(() => _changes.Set(Avatars("health"), 1L), ErrorCodes.NoInstance);
            Assert.Equal(0, _changes.Count);
        }

        // ---- Local player check ----

        [Fact]
        public void LocalCheckPicksOnlyTheLocalPlayer()
        {
            Avatar other = NewAvatar(false, 30), mine = NewAvatar(true, 80);
            _world.Add(other).Add(mine);
            Assert.Equal(1, _changes.Set(Avatars("health", IsMine), 999L));
            Assert.Equal(999, mine.health);
            Assert.Equal(30, other.health);

            ReadResult read = _reader.Read(Avatars("health", IsMine));
            Assert.Equal(999L, read.Value);
            Assert.Equal(1, read.Count);
        }

        [Fact]
        public void LocalCheckComparesNumbersByValue()
        {
            Avatar a = NewAvatar(false);
            a.team = 2;
            _world.Add(a).Add(NewAvatar(false));
            Assert.Equal(1, _reader.Read(Avatars("health", new LocalCheck("team", 2.0))).Count);
            Fails(() => _reader.Read(Avatars("health", new LocalCheck("team", true))), ErrorCodes.NoInstance);
        }

        [Fact]
        public void InstancesWhoseCheckCannotBeReadAreNotLocal()
        {
            Avatar broken = new Avatar { view = null }, mine = NewAvatar(true, 5);
            _world.Add(broken).Add(mine);
            Assert.Equal(5L, _reader.Read(Avatars("health", IsMine)).Value);
        }

        [Fact]
        public void NoLocalPlayerIsNoInstance()
        {
            _world.Add(NewAvatar(false));
            var e = Fails(() => _changes.Set(Avatars("health", IsMine), 1L), ErrorCodes.NoInstance);
            Assert.Contains("local player check", e.Message);
        }

        [Fact]
        public void ATypoInTheCheckIsReportedEvenWithoutInstances()
        {
            var e = Fails(() => _reader.Read(Avatars("health", new LocalCheck("veiw.IsMine", true))), ErrorCodes.MemberNotFound);
            Assert.StartsWith("Local player check:", e.Message);
        }

        // ---- Freezing ----

        [Fact]
        public void FreezeKeepsTheValueUntilUnfreeze()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            Assert.Equal(1, _changes.Freeze(Avatars("health"), 100L));
            a.health = 10; // the game hurts the player
            _changes.Tick();
            Assert.Equal(100, a.health);

            _changes.Unfreeze(Avatars("health"));
            Assert.Equal(80, a.health);
            a.health = 10;
            _changes.Tick();
            Assert.Equal(10, a.health);
        }

        [Fact]
        public void KeepEachKeepsEveryInstanceAtItsOwnValue()
        {
            Avatar a = NewAvatar(true, 14);
            Avatar b = NewAvatar(false, 30);
            _world.Add(a);
            _world.Add(b);
            Assert.Equal(2, _changes.Freeze(Avatars("health"), 1L, keepEach: true));
            Assert.Equal(14, a.health);
            a.health = 3; // shots fired
            b.health = 0;
            _changes.Tick();
            Assert.Equal(14, a.health);
            Assert.Equal(30, b.health);
            _changes.Unfreeze(Avatars("health"));
            a.health = 2;
            _changes.Tick();
            Assert.Equal(2, a.health);
        }

        [Fact]
        public void RefillLetsTheValueDropAndFillsItBelowThePercent()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            Assert.Equal(1, _changes.Freeze(Avatars("health"), 100L, refillBelow: 25));
            Assert.Equal(80, a.health); // above a quarter of 100: left alone
            a.health = 30; // the game hurts the player
            _changes.Tick();
            Assert.Equal(30, a.health);
            a.health = 24;
            _changes.Tick();
            Assert.Equal(100, a.health);
            a.health = 60;
            // Switching off leaves the value as the game has it.
            _changes.Unfreeze(Avatars("health"));
            Assert.Equal(60, a.health);
        }

        [Fact]
        public void RefillWithKeepEachFillsEveryInstanceToItsOwnValue()
        {
            Avatar a = NewAvatar(true, 12);
            Avatar b = NewAvatar(false, 40);
            _world.Add(a);
            _world.Add(b);
            _changes.Freeze(Avatars("health"), 1L, keepEach: true, refillBelow: 50);
            a.health = 6; // half of 12 is not below half
            b.health = 19;
            _changes.Tick();
            Assert.Equal(6, a.health);
            Assert.Equal(40, b.health);
            a.health = 5;
            _changes.Tick();
            Assert.Equal(12, a.health);
            _changes.RestoreAll();
            Assert.Equal(12, a.health);
        }

        [Fact]
        public void FreezingAgainChangesTheValueButKeepsTheOriginal()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            _changes.Freeze(Avatars("health"), 100L);
            _changes.Freeze(Avatars("health"), 200L);
            _changes.Tick();
            Assert.Equal(200, a.health);
            _changes.Unfreeze(Avatars("health"));
            Assert.Equal(80, a.health);
        }

        [Fact]
        public void SetOnAFrozenTargetIsRefused()
        {
            _world.Add(NewAvatar(true));
            _changes.Freeze(Avatars("health"), 100L);
            Fails(() => _changes.Set(Avatars("health"), 5L), ErrorCodes.BadRequest);
        }

        [Fact]
        public void UnfreezeOfSomethingNotFrozenIsRefused()
        {
            _world.Add(NewAvatar(true));
            Fails(() => _changes.Unfreeze(Avatars("health")), ErrorCodes.BadRequest);
            _changes.Set(Avatars("health"), 5L);
            Fails(() => _changes.Unfreeze(Avatars("health")), ErrorCodes.BadRequest);
        }

        [Fact]
        public void FreezeFindsNewInstancesAndRestoresThemToo()
        {
            Avatar first = NewAvatar(true, 80);
            _world.Add(first);
            _changes.Freeze(Avatars("health"), 100L);

            Avatar late = NewAvatar(true, 50);
            _world.Add(late);
            for (int i = 0; i < GameChanges.RefreshEveryTicks; i++)
            {
                _changes.Tick();
            }
            Assert.Equal(100, late.health);

            _changes.RestoreAll();
            Assert.Equal(80, first.health);
            Assert.Equal(50, late.health);
        }

        [Fact]
        public void FreezeSkipsDestroyedInstancesAndWaitsWhenThereAreNone()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            _changes.Freeze(Avatars("health"), 100L);
            a.Destroyed = true;
            a.health = 1;
            for (int i = 0; i < GameChanges.RefreshEveryTicks * 2; i++)
            {
                _changes.Tick();
            }
            Assert.Equal(1, a.health);
            _changes.RestoreAll();
            Assert.Equal(1, a.health); // destroyed objects are not touched
        }

        [Fact]
        public void TickNeverThrows()
        {
            Avatar a = NewAvatar(true);
            _world.Add(a);
            _changes.Freeze(Avatars("view.mine"), true);
            a.view = null;
            _changes.Tick();
            _changes.RestoreAll();
        }

        [Fact]
        public void RestoreAllPutsBackInReverseOrder()
        {
            Avatar a = NewAvatar(true, 80);
            _world.Add(a);
            _changes.Set(Avatars("health"), 1L);
            _changes.Freeze(Avatars("health", IsMine), 2L);
            _changes.RestoreAll();
            Assert.Equal(80, a.health);
        }
    }
}

namespace Zazam.PayloadCore.Tests.FakeGame
{
#pragma warning disable CS0414, CS0649, CS0169, IDE0051, IDE0044

    public struct Vec3
    {
        public float x, y, z;
    }

    public class View
    {
        public bool mine;

        public bool IsMine => mine;
    }

    public class Avatar : EngineObject
    {
        public int health = 100;
        public float speed = 1f;
        public byte coins;
        public bool alive = true;
        public int team;
        public string name = "you";
        public Weapon weapon;
        public View? view;
        public Vec3 position = new Vec3 { x = 1, y = 2, z = 3 };
        public List<Vec3> path = new() { new Vec3 { z = 3 } };
        public Dictionary<string, int> stats = new() { ["gold"] = 10 };
        public int[] items = { 1, 2, 3 };

        public int Shield { get; private set; }

        public int MaxHealth => 100;

        public Vec3 Spot { get; set; }

        public int Broken
        {
            get => 0;
            set => throw new InvalidOperationException("not now");
        }
    }

    public static class GameRules
    {
        public static float gravity = 9.8f;

        public const int MaxPlayers = 4;

        public static int Version => 1;
    }

#pragma warning restore CS0414, CS0649, CS0169, IDE0051, IDE0044
}
