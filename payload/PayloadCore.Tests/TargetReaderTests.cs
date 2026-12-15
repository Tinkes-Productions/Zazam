using System.Reflection;
using Zazam.PayloadCore;
using Zazam.PayloadCore.Tests.FakeGame;

namespace Zazam.PayloadCore.Tests
{
    /// <summary>A stand-in for Unity: instances are registered by hand.</summary>
    internal sealed class FakeWorld : IGameWorld
    {
        private readonly Dictionary<Type, List<object>> _instances = new();

        public FakeWorld Add(object instance)
        {
            if (!_instances.TryGetValue(instance.GetType(), out var list))
            {
                list = new List<object>();
                _instances[instance.GetType()] = list;
            }
            list.Add(instance);
            return this;
        }

        public IReadOnlyList<object> FindInstances(Type type) =>
            _instances.TryGetValue(type, out var list) ? list.Where(o => !IsDestroyed(o)).ToList() : new List<object>();

        public bool IsDestroyed(object obj) => obj is EngineObject e && e.Destroyed;

        /// <summary>Like IL2CPP: a <see cref="DeclaredAs"/> stands for the object it wraps.</summary>
        public object AsActualType(object obj) => obj is DeclaredAs d ? d.Actual : obj;

        public bool CanListInstances(Type type) => typeof(EngineObject).IsAssignableFrom(type);
    }

    public class TargetReaderTests
    {
        private static readonly IReadOnlyList<Assembly> TestAssembly = new[] { typeof(PlayerHealth).Assembly };

        private static TargetReader Reader(FakeWorld world) =>
            new TargetReader(new TypeLookup(() => TestAssembly), world);

        private static ReadResult Read(FakeWorld world, string className, string path, Scope scope = Scope.All) =>
            Reader(world).Read(new Target(className, path, scope));

        private static ProtocolException Fails(FakeWorld world, string className, string path, Scope scope, string code)
        {
            var e = Assert.Throws<ProtocolException>(() => Read(world, className, path, scope));
            Assert.Equal(code, e.Code);
            return e;
        }

        public TargetReaderTests()
        {
            StatsManager.instance = new StatsManager();
            Network.IsMasterClientValue = true;
        }

        // ---- Instances ----

        [Fact]
        public void ReadsAnInstanceField()
        {
            var result = Read(new FakeWorld().Add(new PlayerHealth { health = 75 }), "PlayerHealth", "health");
            Assert.Equal(75L, result.Value);
            Assert.Equal(1, result.Count);
        }

        [Fact]
        public void SeveralInstancesGiveTheFirstValueAndTheCount()
        {
            var world = new FakeWorld()
                .Add(new PlayerHealth { health = 10 })
                .Add(new PlayerHealth { health = 20 })
                .Add(new PlayerHealth { health = 30 });
            var result = Read(world, "PlayerHealth", "health");
            Assert.Equal(10L, result.Value);
            Assert.Equal(3, result.Count);
        }

        [Fact]
        public void LocalPlayerReadsLikeAllForNow()
        {
            var result = Read(new FakeWorld().Add(new PlayerHealth { health = 5 }), "PlayerHealth", "health", Scope.LocalPlayer);
            Assert.Equal(5L, result.Value);
        }

        [Fact]
        public void DestroyedInstancesAreSkipped()
        {
            var world = new FakeWorld()
                .Add(new PlayerHealth { health = 1, Destroyed = true })
                .Add(new PlayerHealth { health = 2 });
            var result = Read(world, "PlayerHealth", "health");
            Assert.Equal(2L, result.Value);
            Assert.Equal(1, result.Count);
        }

        [Fact]
        public void NoInstanceIsReported()
        {
            var e = Fails(new FakeWorld(), "PlayerHealth", "health", Scope.All, ErrorCodes.NoInstance);
            Assert.Contains("No PlayerHealth", e.Message);
        }

        [Fact]
        public void TyposAreFoundEvenWithoutInstances()
        {
            var e = Fails(new FakeWorld(), "PlayerHealth", "helth", Scope.All, ErrorCodes.MemberNotFound);
            // Same wording as the shared example in replies-valid.jsonl.
            Assert.Equal("PlayerHealth has no field or property called \"helth\".", e.Message);
        }

        [Fact]
        public void WrongCaseGetsASuggestion()
        {
            var e = Fails(new FakeWorld(), "PlayerHealth", "Health", Scope.All, ErrorCodes.MemberNotFound);
            Assert.Contains("Did you mean \"health\"?", e.Message);
        }

        [Fact]
        public void PrivateFieldsOfBaseClassesAreFound()
        {
            var result = Read(new FakeWorld().Add(new PlayerHealth()), "PlayerHealth", "maxHealth");
            Assert.Equal(100L, result.Value);
        }

        [Fact]
        public void PropertiesAreRead()
        {
            var result = Read(new FakeWorld().Add(new PlayerHealth { health = 40 }), "PlayerHealth", "IsLow");
            Assert.Equal(true, result.Value);
        }

        [Fact]
        public void IndexersAreNotMembers()
        {
            Fails(new FakeWorld().Add(new PlayerHealth()), "PlayerHealth", "Item", Scope.All, ErrorCodes.MemberNotFound);
        }

        [Fact]
        public void ThrowingGetterIsAnErrorNotACrash()
        {
            var e = Fails(new FakeWorld().Add(new PlayerHealth()), "PlayerHealth", "Broken", Scope.All, ErrorCodes.Internal);
            Assert.Contains("InvalidOperationException", e.Message);
        }

        // ---- Statics ----

        [Fact]
        public void ReadsAStaticPathIntoADictionary()
        {
            var result = Read(new FakeWorld(), "StatsManager", "instance.runStats[currency]", Scope.Static);
            Assert.Equal(1500L, result.Value);
            Assert.Equal(1, result.Count);
        }

        [Fact]
        public void ReadsAStaticPropertyByFullName()
        {
            var result = Read(new FakeWorld(), "Zazam.PayloadCore.Tests.FakeGame.Network", "IsMasterClient", Scope.Static);
            Assert.Equal(true, result.Value);
        }

        [Fact]
        public void ScopeMustMatchTheFirstMember()
        {
            var notStatic = Fails(new FakeWorld(), "PlayerHealth", "health", Scope.Static, ErrorCodes.MemberNotFound);
            Assert.Contains("is not static", notStatic.Message);
            var isStatic = Fails(new FakeWorld(), "StatsManager", "instance", Scope.All, ErrorCodes.MemberNotFound);
            Assert.Contains("needs scope static", isStatic.Message);
        }

        [Fact]
        public void StaticMembersDeeperInThePathAreFine()
        {
            var result = Read(new FakeWorld(), "StatsManager", "instance.Version", Scope.Static);
            Assert.Equal(3L, result.Value);
        }

        [Fact]
        public void NullOnTheWayIsNoInstance()
        {
            StatsManager.instance = null;
            var e = Fails(new FakeWorld(), "StatsManager", "instance.runStats[currency]", Scope.Static, ErrorCodes.NoInstance);
            Assert.Contains("StatsManager.instance is empty", e.Message);
        }

        [Fact]
        public void DestroyedObjectOnTheWayIsNoInstance()
        {
            StatsManager.instance!.player = new PlayerHealth { Destroyed = true };
            Fails(new FakeWorld(), "StatsManager", "instance.player.health", Scope.Static, ErrorCodes.NoInstance);
        }

        // ---- Indexes ----

        [Fact]
        public void ListPositions()
        {
            Assert.Equal(20L, Read(new FakeWorld(), "StatsManager", "instance.upgrades[1]", Scope.Static).Value);
            Assert.Equal(7L, Read(new FakeWorld(), "StatsManager", "instance.slots[0]", Scope.Static).Value);
            Assert.Equal(4L, Read(new FakeWorld(), "StatsManager", "instance.grid[1][0]", Scope.Static).Value);
        }

        [Fact]
        public void ListErrors()
        {
            var past = Fails(new FakeWorld(), "StatsManager", "instance.upgrades[3]", Scope.Static, ErrorCodes.MemberNotFound);
            Assert.Contains("has 3 items", past.Message);
            Fails(new FakeWorld(), "StatsManager", "instance.upgrades[first]", Scope.Static, ErrorCodes.WrongType);
            Fails(new FakeWorld(), "StatsManager", "instance.upgrades[99999999999]", Scope.Static, ErrorCodes.MemberNotFound);
        }

        [Fact]
        public void DictionaryKeysOfOtherTypes()
        {
            Assert.Equal(2L, Read(new FakeWorld(), "StatsManager", "instance.byLevel[5]", Scope.Static).Value);
            Assert.Equal(0.5f, Read(new FakeWorld(), "StatsManager", "instance.byItem[Shotgun]", Scope.Static).Value);
            Assert.Equal(1500L, Read(new FakeWorld(), "StatsManager", "instance.runStats[\"currency\"]", Scope.Static).Value);
        }

        [Fact]
        public void DictionaryErrors()
        {
            var missing = Fails(new FakeWorld(), "StatsManager", "instance.runStats[gold]", Scope.Static, ErrorCodes.MemberNotFound);
            Assert.Contains("no key \"gold\"", missing.Message);
            Fails(new FakeWorld(), "StatsManager", "instance.byItem[Sword]", Scope.Static, ErrorCodes.MemberNotFound);
            // Enum keys go by name only, not by number.
            Fails(new FakeWorld(), "StatsManager", "instance.byItem[0]", Scope.Static, ErrorCodes.MemberNotFound);
            Fails(new FakeWorld(), "StatsManager", "instance.byLevel[five]", Scope.Static, ErrorCodes.WrongType);
            Fails(new FakeWorld(), "StatsManager", "instance.byLevel[99999999999]", Scope.Static, ErrorCodes.WrongType);
        }

        [Fact]
        public void IndexingSomethingElseIsWrongType()
        {
            Fails(new FakeWorld(), "StatsManager", "instance.label[0]", Scope.Static, ErrorCodes.WrongType);
        }

        // ---- IL2CPP shapes ----

        [Fact]
        public void IndexerListsLikeIl2Cpp()
        {
            Assert.Equal(20L, Read(new FakeWorld(), "StatsManager", "instance.il2cppList[1]", Scope.Static).Value);
            var past = Fails(new FakeWorld(), "StatsManager", "instance.il2cppList[2]", Scope.Static, ErrorCodes.MemberNotFound);
            Assert.Contains("has 2 items", past.Message);
            Fails(new FakeWorld(), "StatsManager", "instance.il2cppList[x]", Scope.Static, ErrorCodes.WrongType);
            Assert.Equal(8L, Read(new FakeWorld(), "StatsManager", "instance.il2cppArray[0]", Scope.Static).Value);
        }

        [Fact]
        public void IndexerDictionariesLikeIl2Cpp()
        {
            Assert.Equal(3L, Read(new FakeWorld(), "StatsManager", "instance.il2cppDictionary[wood]", Scope.Static).Value);
            var missing = Fails(new FakeWorld(), "StatsManager", "instance.il2cppDictionary[stone]", Scope.Static, ErrorCodes.MemberNotFound);
            Assert.Contains("no key \"stone\"", missing.Message);
        }

        [Fact]
        public void IndexerCollectionsCanBeWritten()
        {
            var reader = Reader(new FakeWorld());
            var list = reader.Resolve(new Target("StatsManager", "instance.il2cppList[0]", Scope.Static));
            Assert.Equal(10, reader.Write(list, null, 99L));
            Assert.Equal(99, StatsManager.instance!.il2cppList[0]);
            var dictionary = reader.Resolve(new Target("StatsManager", "instance.il2cppDictionary[wood]", Scope.Static));
            reader.Write(dictionary, null, 50L);
            Assert.Equal(50, StatsManager.instance.il2cppDictionary["wood"]);
            var array = reader.Resolve(new Target("StatsManager", "instance.il2cppArray[0]", Scope.Static));
            var e = Assert.Throws<ProtocolException>(() => reader.Write(array, null, 1L));
            Assert.Equal(ErrorCodes.WrongType, e.Code);
        }

        [Fact]
        public void ObjectsAreReadAsTheirActualClass()
        {
            StatsManager.instance!.declared = new DeclaredAs(new PlayerHealth { health = 64 });
            Assert.Equal(64L, Read(new FakeWorld(), "StatsManager", "instance.declared.health", Scope.Static).Value);
        }

        // ---- Value types ----

        [Fact]
        public void NumbersKeepTheirKind()
        {
            var world = new FakeWorld();
            Assert.IsType<float>(Read(world, "StatsManager", "instance.speed", Scope.Static).Value);
            Assert.IsType<double>(Read(world, "StatsManager", "instance.precise", Scope.Static).Value);
            Assert.Equal(200L, Read(world, "StatsManager", "instance.small", Scope.Static).Value);
            Assert.Equal(42L, Read(world, "StatsManager", "instance.unsigned", Scope.Static).Value);
        }

        [Fact]
        public void AnEnumReadsAsItsNumber()
        {
            var world = new FakeWorld();
            Assert.Equal((long)(int)Weapon.Pistol, Read(world, "StatsManager", "instance.weapon", Scope.Static).Value);
        }

        [Theory]
        [InlineData("instance.huge")]
        [InlineData("instance.broken")]
        [InlineData("instance.label")]
        [InlineData("instance.upgrades")]
        public void UnsupportedValuesAreWrongType(string path)
        {
            Fails(new FakeWorld(), "StatsManager", path, Scope.Static, ErrorCodes.WrongType);
        }

        [Fact]
        public void ReadValuesFitTheReplyFormat()
        {
            object value = Read(new FakeWorld(), "StatsManager", "instance.speed", Scope.Static).Value;
            Assert.Equal("{\"seq\":1,\"ok\":true,\"value\":99.5}", Protocol.ValueReply(1, value));
        }

        // ---- Class lookup ----

        [Fact]
        public void UnknownClass()
        {
            Fails(new FakeWorld(), "NoSuchClass", "x", Scope.Static, ErrorCodes.ClassNotFound);
        }

        [Fact]
        public void SharedShortNamesNeedTheFullName()
        {
            var e = Fails(new FakeWorld(), "Duplicate", "value", Scope.Static, ErrorCodes.ClassNotFound);
            Assert.Contains("full name", e.Message);
            Assert.Equal(1L, Read(new FakeWorld(), "Zazam.PayloadCore.Tests.FakeGame.Duplicate", "value", Scope.Static).Value);
            Assert.Equal(2L, Read(new FakeWorld(), "Zazam.PayloadCore.Tests.OtherGame.Duplicate", "value", Scope.Static).Value);
        }

        [Fact]
        public void NestedClassesWithDotOrPlus()
        {
            Assert.Equal(9L, Read(new FakeWorld(), "Zazam.PayloadCore.Tests.FakeGame.Network.Settings", "tickRate", Scope.Static).Value);
            Assert.Equal(9L, Read(new FakeWorld(), "Zazam.PayloadCore.Tests.FakeGame.Network+Settings", "tickRate", Scope.Static).Value);
            Assert.Equal(9L, Read(new FakeWorld(), "Settings", "tickRate", Scope.Static).Value);
        }

        [Fact]
        public void LookupNoticesNewlyLoadedAssemblies()
        {
            var assemblies = new List<Assembly>();
            var lookup = new TypeLookup(() => assemblies);
            Assert.Throws<ProtocolException>(() => lookup.Find("PlayerHealth"));
            assemblies.Add(typeof(PlayerHealth).Assembly);
            Assert.Equal(typeof(PlayerHealth), lookup.Find("PlayerHealth"));
        }
    }
}

namespace Zazam.PayloadCore.Tests.FakeGame
{
    // Plain classes shaped like a Unity game's scripts. Fields are written to
    // only through reflection or object initialisers, hence the pragmas.
#pragma warning disable CS0414, CS0649, CS0169, IDE0051, IDE0044

    public enum Weapon
    {
        Pistol,
        Shotgun,
    }

    /// <summary>Like UnityEngine.Object: can be destroyed while C# still holds it.</summary>
    public class EngineObject
    {
        public bool Destroyed;
    }

    public class HealthBase : EngineObject
    {
        private int maxHealth = 100;
    }

    public class PlayerHealth : HealthBase
    {
        public int health = 100;

        public bool IsLow => health < 50;

        public int Broken => throw new InvalidOperationException("not ready");

        public int this[int i] => i;
    }

    public class StatsManager
    {
        public static StatsManager? instance;

        public static int Version => 3;

        public Dictionary<string, int> runStats = new() { ["currency"] = 1500 };
        public Dictionary<int, long> byLevel = new() { [5] = 2 };
        public Dictionary<Weapon, float> byItem = new() { [Weapon.Shotgun] = 0.5f };
        public List<int> upgrades = new() { 10, 20, 30 };
        public int[] slots = { 7 };
        public List<List<int>> grid = new() { new() { 1 }, new() { 4 } };
        public PlayerHealth? player;
        public string label = "hello";
        public float speed = 99.5f;
        public double precise = 0.25;
        public byte small = 200;
        public uint unsigned = 42;
        public ulong huge = ulong.MaxValue;
        public float broken = float.NaN;
        public Weapon weapon = Weapon.Pistol;
        public IndexerList<int> il2cppList = new(10, 20);
        public ReadOnlyIndexerList<int> il2cppArray = new(8);
        public IndexerDictionary<string, int> il2cppDictionary = new("wood", 3);
        public EngineObject? declared;
    }

    /// <summary>
    /// Like an IL2CPP object handed out as its field's declared class: the
    /// real class's members are not on it.
    /// </summary>
    public sealed class DeclaredAs : EngineObject
    {
        public DeclaredAs(object actual) => Actual = actual;

        public object Actual { get; }
    }

    /// <summary>Shaped like Il2CppSystem.Collections.Generic.List: no .NET collection interfaces.</summary>
    public sealed class IndexerList<T>
    {
        private readonly List<T> _items;

        public IndexerList(params T[] items) => _items = new List<T>(items);

        public int Count => _items.Count;

        public T this[int index]
        {
            get => _items[index];
            set => _items[index] = value;
        }
    }

    /// <summary>Shaped like an IL2CPP array whose items cannot be replaced.</summary>
    public sealed class ReadOnlyIndexerList<T>
    {
        private readonly T[] _items;

        public ReadOnlyIndexerList(params T[] items) => _items = items;

        public int Length => _items.Length;

        public T this[int index] => _items[index];
    }

    /// <summary>Shaped like Il2CppSystem.Collections.Generic.Dictionary.</summary>
    public sealed class IndexerDictionary<TKey, TValue>
        where TKey : notnull
    {
        private readonly Dictionary<TKey, TValue> _items = new();

        public IndexerDictionary(TKey key, TValue value) => _items[key] = value;

        public bool ContainsKey(TKey key) => _items.ContainsKey(key);

        public TValue this[TKey key]
        {
            get => _items[key];
            set => _items[key] = value;
        }
    }

    public static class Network
    {
        public static bool IsMasterClientValue;

        public static bool IsMasterClient => IsMasterClientValue;

        public static class Settings
        {
            public static int tickRate = 9;
        }
    }

    public static class Duplicate
    {
        public static int value = 1;
    }

#pragma warning restore CS0414, CS0649, CS0169, IDE0051, IDE0044
}

namespace Zazam.PayloadCore.Tests.OtherGame
{
    public static class Duplicate
    {
        public static int value = 2;
    }
}
