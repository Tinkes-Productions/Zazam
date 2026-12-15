using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using Microsoft.Diagnostics.Runtime;
using Zazam.PayloadCore;

namespace Zazam.ClrReader
{
    /// <summary>
    /// A place in the game's memory that a cheat reads or writes.
    /// <see cref="Owner"/> is the object the place is in, and
    /// <see cref="MethodTable"/> its type's id: the app checks that the
    /// object is still there before each write, because the garbage collector
    /// moves objects. A static number has no owner (0): it does not move.
    /// </summary>
    public sealed class ClrPlace
    {
        public ClrPlace(ulong owner, ulong methodTable, ulong address, string type)
        {
            Owner = owner;
            MethodTable = methodTable;
            Address = address;
            Type = type;
        }

        public ulong Owner { get; }
        public ulong MethodTable { get; }
        public ulong Address { get; }
        /// <summary><c>bool</c>, <c>u8</c>, <c>i32</c>, <c>i64</c>, <c>f32</c> or <c>f64</c>.</summary>
        public string Type { get; }
    }

    /// <summary>
    /// Reads a .NET game (.NET Framework or .NET) from outside, as a debugger
    /// does: its classes, their fields and the objects on its heap. Finds
    /// values by their names with the same rules as the Unity plugin, and
    /// tells the app where a cheat's value is. Never writes.
    /// </summary>
    public sealed class ClrGame : IDisposable
    {
        public const int MaxResults = ValueFinder.MaxResults;
        private const int MaxClassesToList = 300;
        private const int MaxPlaces = 256;
        private const int KeepPerType = 16;
        /// <summary>
        /// The most fields a value wrapper has. Stardew Valley's <c>NetIntDelta</c>
        /// keeps about twenty with its base classes (ticks, flags, limits).
        /// </summary>
        private const int MaxWrapperFields = 32;
        /// <summary>A wrapper's number, best name first.</summary>
        private static readonly string[] WrapperValueNames = { "value", "val", "v", "targetvalue" };
        /// <summary>
        /// A class with more live objects than this is a table or a world full
        /// of things (item definitions, pickups): it only offers what each
        /// object keeps for itself, as in Unreal and RE Engine games.
        /// </summary>
        private const int MaxInstances = 64;
        private static readonly string[] ItemKinds = { "ammo", "durability" };
        private static readonly TimeSpan WalkLimit = TimeSpan.FromSeconds(40);
        private static readonly TimeSpan FindLimit = TimeSpan.FromSeconds(20);

        private readonly DataTarget _target;
        private ClrRuntime _runtime;
        private readonly Dictionary<ulong, bool> _gameTypes = new Dictionary<ulong, bool>();

        private ClrGame(DataTarget target, ClrRuntime runtime)
        {
            _target = target;
            _runtime = runtime;
        }

        /// <summary>The runtime's version, like <c>4.8.4645.0</c>.</summary>
        public string Version => _runtime.ClrInfo.Version.ToString();

        /// <summary>Opens the game for reading. Throws if it does not run .NET.</summary>
        public static ClrGame Attach(int pid)
        {
            DataTarget target = DataTarget.AttachToProcess(pid, false);
            try
            {
                ClrInfo? clr = target.ClrVersions.FirstOrDefault();
                if (clr == null)
                {
                    throw new InvalidOperationException("This game does not run on .NET.");
                }
                return new ClrGame(target, clr.CreateRuntime());
            }
            catch
            {
                target.Dispose();
                throw;
            }
        }

        public void Dispose()
        {
            _runtime.Dispose();
            _target.Dispose();
        }

        /// <summary>Forgets what was read, so the next look sees the game as it is now.</summary>
        public void Refresh()
        {
            _runtime.FlushCachedData();
        }

        private ClrHeap Heap => _runtime.Heap;

        // ---- Find values -------------------------------------------------

        /// <summary>The likely values, best first, as the Unity plugin finds them.</summary>
        public IReadOnlyList<FoundValue> Find()
        {
            Refresh();
            var clock = Stopwatch.StartNew();
            var found = new Dictionary<string, FoundValue>(StringComparer.Ordinal);
            Dictionary<ClrType, (int Count, List<ulong> First)> live = Walk(null);
            var shortNames = ShortNameCounts(live.Keys.Concat(GameTypes()));

            var toList = new List<KeyValuePair<int, ClrType>>();
            foreach (ClrType type in live.Keys)
            {
                int promise = Promise(type, Context(type));
                if (promise > 0)
                {
                    toList.Add(new KeyValuePair<int, ClrType>(promise, type));
                }
            }
            var classes = toList.OrderByDescending(e => e.Key).Take(MaxClassesToList).Select(e => e.Value).ToList();
            // A class listed on its own is not listed again inside another
            // (Stardew Valley's Farmer, not BuffManager.Player.health too).
            var listed = new HashSet<ulong>(classes.Select(t => t.MethodTable));

            foreach (ClrType type in GameTypes())
            {
                try
                {
                    FindStatic(type, shortNames, listed, found);
                }
                catch (Exception)
                {
                    // One class that cannot be read does not stop the rest.
                }
            }

            foreach (ClrType type in classes)
            {
                if (clock.Elapsed > FindLimit + WalkLimit)
                {
                    break;
                }
                try
                {
                    var (count, first) = live[type];
                    var visit = new Visit(ClassName(type, shortNames), Scope.All, count, count > MaxInstances, listed);
                    FindIn(type, first[0], false, "", Context(type), visit, 0, found);
                }
                catch (Exception)
                {
                }
            }

            return found.Values
                .OrderByDescending(f => f.Score)
                .ThenBy(f => f.IsMax)
                .ThenBy(f => f.ClassName, StringComparer.Ordinal)
                .ThenBy(f => f.Path, StringComparer.Ordinal)
                .Take(MaxResults)
                .ToList();
        }

        private void FindStatic(ClrType type, Dictionary<string, int> shortNames, HashSet<ulong> listed, Dictionary<string, FoundValue> found)
        {
            ClrAppDomain? domain = DomainOf(type);
            if (domain == null)
            {
                return;
            }
            List<string> context = Context(type);
            foreach (ClrStaticField field in type.StaticFields)
            {
                string? name = MemberName(field);
                if (name == null || !field.IsInitialized(domain))
                {
                    continue;
                }
                string? scalar = ScalarName(field.ElementType);
                if (IsReadOnly(field) && (scalar != null || !field.IsObjectReference))
                {
                    // A readonly number never changes; a readonly singleton
                    // (static readonly Economy Instance) still has values inside.
                    continue;
                }
                if (scalar != null)
                {
                    NameMatch? match = ValueNames.Classify(name, context, field.ElementType == ClrElementType.Boolean);
                    if (match != null)
                    {
                        object? value = ReadScalar(field.GetAddress(domain), field.ElementType);
                        Add(found, new FoundValue(ClassName(type, shortNames), name, Scope.Static, match, scalar, value, 1));
                    }
                }
                else if (field.IsObjectReference && field.Type != null && SameType(field.Type, type))
                {
                    // A singleton: Economy.Instance.gold.
                    ulong instance = field.ReadObject(domain).Address;
                    ClrType? actual = instance == 0 ? null : Heap.GetObjectType(instance);
                    if (actual != null)
                    {
                        var visit = new Visit(ClassName(type, shortNames), Scope.Static, 1, false, listed);
                        FindIn(actual, instance, false, name + ".", context, visit, 0, found);
                    }
                }
            }
        }

        /// <summary>How much a class is worth looking into: its best value's score, or 1 for a player-like class with holders.</summary>
        private int Promise(ClrType type, List<string> context)
        {
            int best = 0;
            bool hasHolder = false;
            foreach (ClrInstanceField field in GameFields(type))
            {
                string? name = MemberName(field);
                if (name == null)
                {
                    continue;
                }
                if (ScalarName(field.ElementType) != null)
                {
                    NameMatch? match = ValueNames.Classify(name, context, field.ElementType == ClrElementType.Boolean);
                    if (match != null)
                    {
                        best = Math.Max(best, match.Score);
                    }
                }
                else if (field.Type != null && IsHolder(field.Type))
                {
                    // A wrapper like NetInt counts as the value it wraps.
                    if (Wrapped(field.Type) != null)
                    {
                        NameMatch? match = ValueNames.Classify(name, context, false);
                        if (match != null)
                        {
                            best = Math.Max(best, match.Score);
                        }
                    }
                    hasHolder = true;
                }
            }
            if (best == 0 && hasHolder && ValueNames.ContextScore(context) > 0)
            {
                best = 1;
            }
            return best;
        }

        /// <summary>Where a value was found: its class and how many objects have it.</summary>
        private sealed class Visit
        {
            public Visit(string className, Scope scope, int count, bool itemsOnly, HashSet<ulong> listed)
            {
                ClassName = className;
                Scope = scope;
                Count = count;
                ItemsOnly = itemsOnly;
                Listed = listed;
            }

            public string ClassName { get; }
            public Scope Scope { get; }
            public int Count { get; }
            /// <summary>True for a class with many objects: only ammo and durability.</summary>
            public bool ItemsOnly { get; }
            /// <summary>Classes listed on their own, by method table.</summary>
            public HashSet<ulong> Listed { get; }

            public bool Wants(NameMatch match) => !ItemsOnly || Array.IndexOf(ItemKinds, match.Kind) >= 0;
        }

        /// <summary>The values in one object (or struct), and one level into the plain objects and structs it holds.</summary>
        private void FindIn(ClrType type, ulong address, bool interior, string prefix, List<string> context,
            Visit visit, int depth, Dictionary<string, FoundValue> found)
        {
            foreach (ClrInstanceField field in GameFields(type))
            {
                try
                {
                    string? name = MemberName(field);
                    if (name == null)
                    {
                        continue;
                    }
                    ulong at = field.GetAddress(address, interior);
                    string? scalar = ScalarName(field.ElementType);
                    if (scalar != null)
                    {
                        NameMatch? match = ValueNames.Classify(name, context, field.ElementType == ClrElementType.Boolean);
                        if (match != null && visit.Wants(match))
                        {
                            Add(found, new FoundValue(visit.ClassName, prefix + name, visit.Scope, match, scalar,
                                ReadScalar(at, field.ElementType), visit.Count));
                        }
                        continue;
                    }
                    if (depth > 0 || field.Type == null || !IsHolder(field.Type))
                    {
                        continue;
                    }
                    var deeper = new List<string>(context) { name, ShortName(field.Type.Name ?? "") };
                    if (field.IsValueType)
                    {
                        FindIn(field.Type, at, true, prefix + name + ".", deeper, visit, depth + 1, found);
                        continue;
                    }
                    ulong held = ReadPointer(at);
                    ClrType? actual = held == 0 ? null : Heap.GetObjectType(held);
                    if (actual == null)
                    {
                        continue;
                    }
                    ClrInstanceField? inner = Wrapped(actual);
                    if (inner != null)
                    {
                        // health -> health.value, named by the outer field.
                        NameMatch? match = ValueNames.Classify(name, context, inner.ElementType == ClrElementType.Boolean);
                        if (match != null && visit.Wants(match))
                        {
                            string innerName = MemberName(inner)!;
                            Add(found, new FoundValue(visit.ClassName, prefix + name + "." + innerName, visit.Scope, match,
                                ScalarName(inner.ElementType)!, ReadScalar(inner.GetAddress(held), inner.ElementType), visit.Count));
                        }
                        continue;
                    }
                    if (visit.Listed.Contains(actual.MethodTable))
                    {
                        // Listed on its own: FarmerSprite.owner is the Farmer.
                        continue;
                    }
                    FindIn(actual, held, false, prefix + name + ".", deeper, visit, depth + 1, found);
                }
                catch (Exception)
                {
                }
            }
        }

        /// <summary>
        /// The one number in a small wrapper class like Stardew Valley's
        /// <c>NetInt</c> or an anti-cheat <c>SafeInt</c>, when the class is one.
        /// </summary>
        private ClrInstanceField? Wrapped(ClrType type)
        {
            if (type.IsValueType)
            {
                return null;
            }
            // Netcode wrappers keep more fields of their own (target value,
            // interpolation, dirty ticks); a class with many fields is no wrapper.
            var fields = GameFields(type, readOnlyHolders: false).ToList();
            if (fields.Count == 0 || fields.Count > MaxWrapperFields)
            {
                return null;
            }
            ClrInstanceField? best = null;
            int bestRank = int.MaxValue;
            foreach (ClrInstanceField field in fields)
            {
                if (ScalarName(field.ElementType) == null)
                {
                    continue;
                }
                string n = (MemberName(field) ?? "").TrimStart('_').ToLowerInvariant();
                int rank = Array.IndexOf(WrapperValueNames, n);
                if (rank >= 0 && rank < bestRank)
                {
                    best = field;
                    bestRank = rank;
                }
            }
            return best;
        }

        private static void Add(Dictionary<string, FoundValue> found, FoundValue value)
        {
            if (value.ClassName.Length > 200 || value.Path.Length > Protocol.MaxNameLength)
            {
                return;
            }
            if (!found.TryGetValue(value.Key, out FoundValue? old) || old.Score < value.Score)
            {
                found[value.Key] = value;
            }
        }

        // ---- Places --------------------------------------------------------

        /// <summary>
        /// Where <paramref name="path"/> is in every live object of
        /// <paramref name="className"/> (or a class that extends it), or in
        /// its static field for <c>static</c> scope.
        /// </summary>
        public IReadOnlyList<ClrPlace> Places(string className, string path, bool isStatic)
        {
            Refresh();
            string[] parts = path.Split('.');
            if (parts.Any(p => p.Length == 0))
            {
                throw new ArgumentException("The path " + path + " has an empty part.");
            }
            List<ClrType> types = TypesNamed(className);
            if (types.Count == 0)
            {
                throw new KeyNotFoundException("The game has no class called " + className
                    + ". The cheat may need an update for this version of the game.");
            }
            var places = new List<ClrPlace>();
            string? problem = null;
            if (isStatic)
            {
                foreach (ClrType type in types)
                {
                    ClrStaticField? field = FindStaticField(type, parts[0]);
                    ClrAppDomain? domain = DomainOf(type);
                    if (field == null || domain == null || !field.IsInitialized(domain))
                    {
                        problem ??= className + " has no static field called " + parts[0] + ".";
                        continue;
                    }
                    ulong at = field.GetAddress(domain);
                    if (parts.Length == 1)
                    {
                        string? kind = PlaceType(field.ElementType)
                            ?? throw new InvalidOperationException(className + "." + parts[0] + " is not a number or a bool.");
                        places.Add(new ClrPlace(0, 0, at, kind));
                        continue;
                    }
                    try
                    {
                        places.Add(Follow(at, field, parts, 1, className));
                    }
                    catch (Exception e)
                    {
                        problem ??= e.Message;
                    }
                }
            }
            else
            {
                var wanted = new HashSet<ulong>(types.Select(t => t.MethodTable));
                foreach (ClrObject obj in Objects())
                {
                    if (places.Count >= MaxPlaces)
                    {
                        break;
                    }
                    if (obj.Type == null || !Extends(obj.Type, wanted))
                    {
                        continue;
                    }
                    try
                    {
                        places.Add(Resolve(obj.Address, obj.Type, parts, className));
                    }
                    catch (Exception e)
                    {
                        problem ??= e.Message;
                    }
                }
            }
            if (places.Count == 0)
            {
                throw new InvalidOperationException(problem ?? "Nothing in the game has this value right now. Try again in a level or a world.");
            }
            return places;
        }

        /// <summary>Follows <paramref name="parts"/> from an object.</summary>
        private ClrPlace Resolve(ulong obj, ClrType type, string[] parts, string owner)
        {
            ulong container = obj;
            ulong address = obj;
            bool interior = false;
            for (int i = 0; i < parts.Length; i++)
            {
                ClrInstanceField field = FindField(type, parts[i])
                    ?? throw new KeyNotFoundException(owner + " has no field called " + parts[i] + ".");
                ulong at = field.GetAddress(address, interior);
                if (i + 1 == parts.Length)
                {
                    string kind = PlaceType(field.ElementType)
                        ?? throw new InvalidOperationException(owner + "." + parts[i] + " is not a number or a bool.");
                    return new ClrPlace(container, MethodTableAt(container), at, kind);
                }
                if (field.IsValueType && field.Type != null)
                {
                    address = at;
                    interior = true;
                    type = field.Type;
                }
                else if (field.IsObjectReference)
                {
                    address = ReadPointer(at);
                    ClrType? next = address == 0 ? null : Heap.GetObjectType(address);
                    if (next == null)
                    {
                        throw new InvalidOperationException(owner + "." + parts[i] + " is empty right now.");
                    }
                    container = address;
                    interior = false;
                    type = next;
                }
                else
                {
                    throw new InvalidOperationException(owner + "." + parts[i] + " is a number, so there is nothing inside it.");
                }
                owner += "." + parts[i];
            }
            throw new InvalidOperationException("The path is empty.");
        }

        /// <summary>Follows the rest of the path from a static field.</summary>
        private ClrPlace Follow(ulong at, ClrStaticField field, string[] parts, int from, string owner)
        {
            if (field.IsObjectReference)
            {
                ulong obj = ReadPointer(at);
                ClrType? type = obj == 0 ? null : Heap.GetObjectType(obj);
                if (type == null)
                {
                    throw new InvalidOperationException(owner + "." + parts[0] + " is empty right now.");
                }
                return Resolve(obj, type, parts.Skip(from).ToArray(), owner + "." + parts[0]);
            }
            throw new InvalidOperationException(owner + "." + parts[0] + " cannot be followed further.");
        }

        // ---- Heap --------------------------------------------------------

        /// <summary>Live objects of the game's own classes: how many of each, and the first few.</summary>
        private Dictionary<ClrType, (int, List<ulong>)> Walk(HashSet<ulong>? only)
        {
            var clock = Stopwatch.StartNew();
            var byMt = new Dictionary<ulong, (ClrType Type, int Count, List<ulong> First)>();
            int seen = 0;
            foreach (ClrObject obj in Objects())
            {
                if ((++seen & 0xFFF) == 0 && clock.Elapsed > WalkLimit)
                {
                    break;
                }
                ClrType? type = obj.Type;
                if (type == null || type.IsArray || type.IsString || type.IsFree)
                {
                    continue;
                }
                ulong mt = type.MethodTable;
                if (byMt.TryGetValue(mt, out var entry))
                {
                    if (entry.First.Count < KeepPerType)
                    {
                        entry.First.Add(obj.Address);
                    }
                    byMt[mt] = (entry.Type, entry.Count + 1, entry.First);
                    continue;
                }
                if (only != null ? !only.Contains(mt) : !IsGameType(type))
                {
                    continue;
                }
                byMt[mt] = (type, 1, new List<ulong> { obj.Address });
            }
            var result = new Dictionary<ClrType, (int, List<ulong>)>();
            foreach (var entry in byMt.Values)
            {
                result[entry.Type] = (entry.Count, entry.First);
            }
            return result;
        }

        private IEnumerable<ClrObject> Objects()
        {
            ClrHeap heap = Heap;
            if (!heap.CanWalkHeap)
            {
                throw new InvalidOperationException("The game is in the middle of cleaning up its memory. Try again in a moment.");
            }
            return heap.EnumerateObjects();
        }

        /// <summary>Every loaded class of the game's own assemblies.</summary>
        private IEnumerable<ClrType> GameTypes()
        {
            var seen = new HashSet<ulong>();
            foreach (ClrModule module in _runtime.EnumerateModules())
            {
                if (!IsGameModule(module))
                {
                    continue;
                }
                foreach ((ulong mt, int _) in module.EnumerateTypeDefToMethodTableMap())
                {
                    if (mt == 0 || !seen.Add(mt))
                    {
                        continue;
                    }
                    ClrType? type = _runtime.GetTypeByMethodTable(mt);
                    if (type != null && type.Name != null && IsPlainName(type.Name) && !type.IsEnum)
                    {
                        yield return type;
                    }
                }
            }
        }

        private List<ClrType> TypesNamed(string className)
        {
            string wanted = className.Replace('+', '.');
            bool full = wanted.IndexOf('.') >= 0;
            return GameTypes()
                .Where(t => full ? t.Name!.Replace('+', '.') == wanted : ShortName(t.Name!) == wanted)
                .ToList();
        }

        private bool IsGameType(ClrType type)
        {
            if (_gameTypes.TryGetValue(type.MethodTable, out bool known))
            {
                return known;
            }
            bool game = type.Module != null && IsGameModule(type.Module) && type.Name != null && IsPlainName(type.Name)
                && !type.IsEnum && !type.IsException;
            _gameTypes[type.MethodTable] = game;
            return game;
        }

        /// <summary>A class from the game's own assemblies, generic ones included.</summary>
        private static bool IsGameCode(ClrType type) =>
            type.Module != null && IsGameModule(type.Module) && !type.IsException;

        private static bool IsGameModule(ClrModule module)
        {
            if (module.IsDynamic)
            {
                return false;
            }
            string name = module.Name ?? module.AssemblyName ?? "";
            name = Path.GetFileNameWithoutExtension(name.Replace('\\', '/').Split('/').Last());
            return ValueFinder.IsGameAssemblyName(name);
        }

        /// <summary>
        /// The instance fields, from the class up to the first class that is
        /// not the game's. A generic base class of the game's own counts
        /// (Stardew Valley's <c>NetFieldBase&lt;int, NetIntDelta&gt;</c> keeps the
        /// number). A readonly field counts when it holds an object: only the
        /// reference is fixed, the values inside still change (Stardew Valley
        /// keeps every value in a <c>readonly NetInt</c>).
        /// </summary>
        private IEnumerable<ClrInstanceField> GameFields(ClrType type, bool readOnlyHolders = true)
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);
            foreach (ClrInstanceField field in type.Fields)
            {
                ClrType? owner = field.ContainingType;
                if (owner != null && !owner.IsValueType && !IsGameCode(owner))
                {
                    continue;
                }
                if (IsReadOnly(field) && !(readOnlyHolders && field.IsObjectReference))
                {
                    continue;
                }
                string? name = MemberName(field);
                if (name != null && seen.Add(name))
                {
                    yield return field;
                }
            }
        }

        private ClrInstanceField? FindField(ClrType type, string name)
        {
            foreach (ClrInstanceField field in type.Fields)
            {
                if (field.Name == name || MemberName(field) == name)
                {
                    return field;
                }
            }
            return null;
        }

        private static ClrStaticField? FindStaticField(ClrType type, string name)
        {
            foreach (ClrStaticField field in type.StaticFields)
            {
                if (field.Name == name || MemberName(field) == name)
                {
                    return field;
                }
            }
            return null;
        }

        private ClrAppDomain? DomainOf(ClrType type)
        {
            if (type.Module?.AppDomain != null)
            {
                return type.Module.AppDomain;
            }
            return _runtime.AppDomains.FirstOrDefault();
        }

        private static bool Extends(ClrType type, HashSet<ulong> wanted)
        {
            for (ClrType? t = type; t != null; t = t.BaseType)
            {
                if (wanted.Contains(t.MethodTable))
                {
                    return true;
                }
            }
            return false;
        }

        private static bool SameType(ClrType a, ClrType b) => a.MethodTable == b.MethodTable || a.Name == b.Name;

        /// <summary>A plain class or struct of the game's own, like <c>PlayerStats</c>, that can hold values.</summary>
        private bool IsHolder(ClrType type)
        {
            return !type.IsArray && !type.IsString && !type.IsEnum && !type.IsPrimitive && !type.IsPointer
                && type.Name != null && IsPlainName(type.Name) && IsGameType(type);
        }

        // ---- Reading -------------------------------------------------------

        private ulong ReadPointer(ulong address)
        {
            return _target.DataReader.ReadPointer(address, out ulong value) ? value : 0;
        }

        private ulong MethodTableAt(ulong obj) => obj == 0 ? 0 : ReadPointer(obj);

        private object? ReadScalar(ulong address, ClrElementType type)
        {
            IDataReader reader = _target.DataReader;
            switch (type)
            {
                case ClrElementType.Boolean:
                    return reader.Read(address, out byte b) ? (object)(b != 0) : null;
                case ClrElementType.Int8:
                    return reader.Read(address, out sbyte i8) ? (object)(long)i8 : null;
                case ClrElementType.UInt8:
                    return reader.Read(address, out byte u8) ? (object)(long)u8 : null;
                case ClrElementType.Int32:
                    return reader.Read(address, out int i32) ? (object)(long)i32 : null;
                case ClrElementType.UInt32:
                    return reader.Read(address, out uint u32) ? (object)(long)u32 : null;
                case ClrElementType.Int64:
                    return reader.Read(address, out long i64) ? (object)i64 : null;
                case ClrElementType.UInt64:
                    return reader.Read(address, out ulong u64) && u64 <= long.MaxValue ? (object)(long)u64 : null;
                case ClrElementType.Float:
                    return reader.Read(address, out float f) && !float.IsNaN(f) && !float.IsInfinity(f) ? (object)f : null;
                case ClrElementType.Double:
                    return reader.Read(address, out double d) && !double.IsNaN(d) && !double.IsInfinity(d) ? (object)d : null;
                default:
                    return null;
            }
        }

        // ---- Names ---------------------------------------------------------

        /// <summary><c>bool</c>, <c>int</c> or <c>float</c> for a field Zazam can read and write, otherwise null.</summary>
        public static string? ScalarName(ClrElementType type)
        {
            switch (type)
            {
                case ClrElementType.Boolean:
                    return "bool";
                case ClrElementType.Float:
                case ClrElementType.Double:
                    return "float";
                case ClrElementType.Int8:
                case ClrElementType.UInt8:
                case ClrElementType.Int32:
                case ClrElementType.UInt32:
                case ClrElementType.Int64:
                case ClrElementType.UInt64:
                    return "int";
                default:
                    return null;
            }
        }

        /// <summary>How the app writes a field: <c>bool</c>, <c>u8</c>, <c>i32</c>, <c>i64</c>, <c>f32</c> or <c>f64</c>.</summary>
        public static string? PlaceType(ClrElementType type)
        {
            switch (type)
            {
                case ClrElementType.Boolean:
                    return "bool";
                case ClrElementType.Int8:
                case ClrElementType.UInt8:
                    return "u8";
                case ClrElementType.Int32:
                case ClrElementType.UInt32:
                    return "i32";
                case ClrElementType.Int64:
                case ClrElementType.UInt64:
                    return "i64";
                case ClrElementType.Float:
                    return "f32";
                case ClrElementType.Double:
                    return "f64";
                default:
                    return null;
            }
        }

        /// <summary>The name a mod file uses: a property's name for its backing field, null for compiler-made fields.</summary>
        private static string? MemberName(ClrField field)
        {
            string? name = field.Name;
            if (string.IsNullOrEmpty(name))
            {
                return null;
            }
            string? property = ValueNames.BackingFieldName(name!);
            if (property != null)
            {
                return property;
            }
            return IsIdentifier(name!) ? name : null;
        }

        private static bool IsReadOnly(ClrField field)
        {
            var attributes = field.Attributes;
            return (attributes & System.Reflection.FieldAttributes.InitOnly) != 0
                || (attributes & System.Reflection.FieldAttributes.Literal) != 0;
        }

        private static List<string> Context(ClrType type)
        {
            // With its namespace: StardewValley.Menus.MoneyDial is a menu's.
            // A namespace only ever counts against a class (see ValueNames).
            string full = type.Name ?? "";
            int plus = full.LastIndexOf('+');
            if (plus < 0)
            {
                return new List<string> { full };
            }
            return new List<string> { ShortName(full), full.Substring(0, plus) };
        }

        /// <summary><c>Player</c> for <c>Game.Characters.Player</c> or <c>Game.World+Player</c>.</summary>
        public static string ShortName(string full)
        {
            int cut = Math.Max(full.LastIndexOf('.'), full.LastIndexOf('+'));
            return cut >= 0 ? full.Substring(cut + 1) : full;
        }

        private static Dictionary<string, int> ShortNameCounts(IEnumerable<ClrType> types)
        {
            var counts = new Dictionary<string, int>(StringComparer.Ordinal);
            var seen = new HashSet<string>(StringComparer.Ordinal);
            foreach (ClrType type in types)
            {
                if (type.Name == null || !seen.Add(type.Name))
                {
                    continue;
                }
                string name = ShortName(type.Name);
                counts[name] = counts.TryGetValue(name, out int n) ? n + 1 : 1;
            }
            return counts;
        }

        /// <summary>The short name when no other class has it, otherwise the full name.</summary>
        private static string ClassName(ClrType type, Dictionary<string, int> shortNames)
        {
            string full = type.Name ?? "";
            string name = ShortName(full);
            return shortNames.TryGetValue(name, out int n) && n > 1 ? full.Replace('+', '.') : name;
        }

        /// <summary>A class name without generics or compiler-made parts.</summary>
        private static bool IsPlainName(string name)
        {
            return name.IndexOf('<') < 0 && name.IndexOf('`') < 0 && name.IndexOf('[') < 0 && name.IndexOf('>') < 0;
        }

        private static bool IsIdentifier(string name)
        {
            if (name.Length == 0 || !(char.IsLetter(name[0]) || name[0] == '_'))
            {
                return false;
            }
            foreach (char c in name)
            {
                if (!(char.IsLetterOrDigit(c) || c == '_'))
                {
                    return false;
                }
            }
            return true;
        }

        // ---- Replies -------------------------------------------------------

        /// <summary><c>{"ok":true,"places":[{"owner":1,"mt":2,"address":3,"type":"f32"}]}</c></summary>
        public static string PlacesReply(IReadOnlyList<ClrPlace> places)
        {
            var sb = new StringBuilder("{\"ok\":true,\"places\":[");
            for (int i = 0; i < places.Count; i++)
            {
                ClrPlace p = places[i];
                if (i > 0)
                {
                    sb.Append(',');
                }
                sb.Append("{\"owner\":").Append(p.Owner.ToString(CultureInfo.InvariantCulture))
                    .Append(",\"mt\":").Append(p.MethodTable.ToString(CultureInfo.InvariantCulture))
                    .Append(",\"address\":").Append(p.Address.ToString(CultureInfo.InvariantCulture))
                    .Append(",\"type\":");
                JsonWriter.WriteString(sb, p.Type);
                sb.Append('}');
            }
            return sb.Append("]}").ToString();
        }

        /// <summary><c>{"ok":false,"error":"..."}</c></summary>
        public static string ErrorReply(string message)
        {
            var sb = new StringBuilder("{\"ok\":false,\"error\":");
            JsonWriter.WriteString(sb, message.Length > 1000 ? message.Substring(0, 1000) : message);
            return sb.Append('}').ToString();
        }
    }
}
