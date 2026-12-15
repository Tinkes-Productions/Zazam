using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Reflection;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// What the reader needs from the game engine. MonoPayload and
    /// Il2CppPayload implement it with Unity; tests use plain C# objects.
    /// </summary>
    public interface IGameWorld
    {
        /// <summary>Live instances of a class, in a stable order. Destroyed objects are left out.</summary>
        IReadOnlyList<object> FindInstances(Type type);

        /// <summary>
        /// True for an engine object that has been destroyed but is not yet
        /// null in C# (Unity keeps such objects around).
        /// </summary>
        bool IsDestroyed(object obj);

        /// <summary>
        /// The object as its real class. In IL2CPP games a value comes out as
        /// the class its field was declared with (a <c>Component</c>, say), so
        /// the members of the real class (<c>PlayerHealth</c>) are only found
        /// after this. Mono games return the object as it is.
        /// </summary>
        object AsActualType(object obj);

        /// <summary>
        /// True for a class whose live instances <see cref="FindInstances"/>
        /// can list (in Unity, a class derived from UnityEngine.Object).
        /// </summary>
        bool CanListInstances(Type type);
    }

    /// <summary>A value read from the game and how many instances matched.</summary>
    public readonly struct ReadResult
    {
        public ReadResult(object value, int count)
        {
            Value = value;
            Count = count;
        }

        /// <summary>A bool, long, float or double.</summary>
        public object Value { get; }
        public int Count { get; }
    }

    /// <summary>
    /// A target with its class and first member looked up, from
    /// <see cref="TargetReader.Resolve"/>.
    /// </summary>
    public sealed class ResolvedTarget
    {
        internal ResolvedTarget(Target target, Type type, TargetPath path, MemberInfo first, TargetPath? checkPath, MemberInfo? checkFirst)
        {
            Target = target;
            Type = type;
            Path = path;
            First = first;
            CheckPath = checkPath;
            CheckFirst = checkFirst;
        }

        public Target Target { get; }
        internal Type Type { get; }
        internal TargetPath Path { get; }
        internal MemberInfo First { get; }
        internal TargetPath? CheckPath { get; }
        internal MemberInfo? CheckFirst { get; }
    }

    /// <summary>
    /// Reads and writes a target's value with reflection. Every failure is a
    /// <see cref="ProtocolException"/> with a code the app understands, never a
    /// crash.
    /// </summary>
    public sealed class TargetReader
    {
        private const BindingFlags AnyAccess = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.DeclaredOnly;

        private readonly TypeLookup _types;
        private readonly IGameWorld _world;

        public TargetReader(TypeLookup types, IGameWorld world)
        {
            _types = types;
            _world = world;
        }

        /// <summary>Finds likely values to change in the same game this reader reads.</summary>
        public ValueFinder NewFinder() => new ValueFinder(_types, _world);

        /// <summary>
        /// Reads <paramref name="target"/>. With scope <c>all</c> the value is
        /// the first instance's and the count says how many there are.
        /// </summary>
        /// <remarks>
        /// Scope <c>local-player</c> without a local player check reads every
        /// instance like <c>all</c>. That is only right in single player, where
        /// every player instance is the local one.
        /// </remarks>
        public ReadResult Read(Target target)
        {
            ResolvedTarget resolved = Resolve(target);
            IReadOnlyList<object?> roots = FindRoots(resolved);
            List<Slot> slots = Walk(resolved.Type, resolved.Path, resolved.First, roots[0]);
            Slot leaf = slots[slots.Count - 1];
            return new ReadResult(ToWireValue(leaf.Value, leaf.Where), roots.Count);
        }

        /// <summary>
        /// Looks up the class and the first member of the path (and of the
        /// local player check), so mistakes are reported even while no
        /// instance exists, in a menu for example.
        /// </summary>
        public ResolvedTarget Resolve(Target target)
        {
            Type type = _types.Find(target.ClassName);
            TargetPath path = TargetPath.Parse(target.Path);
            bool isStatic = target.Scope == Scope.Static;
            MemberInfo first = FindMember(type, path.Segments[0].Member, isStatic);

            TargetPath? checkPath = null;
            MemberInfo? checkFirst = null;
            if (target.LocalCheck != null)
            {
                checkPath = TargetPath.Parse(target.LocalCheck.Path);
                try
                {
                    checkFirst = FindNestedMember(type, checkPath.Segments[0].Member);
                }
                catch (ProtocolException e)
                {
                    throw new ProtocolException(e.Code, "Local player check: " + e.Message);
                }
            }
            return new ResolvedTarget(target, type, path, first, checkPath, checkFirst);
        }

        /// <summary>
        /// Where the path starts: <c>null</c> once for scope <c>static</c>,
        /// otherwise each live instance, only the local player's ones when the
        /// target has a local player check. Never empty: no match is a
        /// <c>no-instance</c> error.
        /// </summary>
        public IReadOnlyList<object?> FindRoots(ResolvedTarget target)
        {
            if (target.Target.Scope == Scope.Static)
            {
                return new object?[] { null };
            }
            IReadOnlyList<object> instances = _world.FindInstances(target.Type);
            if (instances.Count == 0)
            {
                throw new ProtocolException(ErrorCodes.NoInstance,
                    "No " + target.Type.Name + " exists in the game right now.");
            }
            LocalCheck? check = target.Target.LocalCheck;
            if (check == null)
            {
                return instances.ToList<object?>();
            }

            var local = new List<object?>();
            foreach (object instance in instances)
            {
                if (IsLocal(target, check, instance))
                {
                    local.Add(instance);
                }
            }
            if (local.Count == 0)
            {
                throw new ProtocolException(ErrorCodes.NoInstance,
                    "No " + target.Type.Name + " passed the local player check (" + check.Path + " = "
                    + JsonWriter.ValueText(check.EqualsValue) + ").");
            }
            return local;
        }

        /// <summary>True if the local player check's path reads as the expected value on this instance.</summary>
        private bool IsLocal(ResolvedTarget target, LocalCheck check, object instance)
        {
            try
            {
                List<Slot> slots = Walk(target.Type, target.CheckPath!, target.CheckFirst!, instance);
                Slot leaf = slots[slots.Count - 1];
                return ValuesEqual(ToWireValue(leaf.Value, leaf.Where), check.EqualsValue);
            }
            catch (ProtocolException)
            {
                // Cannot be read on this instance (not set up yet, say): not the local player.
                return false;
            }
        }

        /// <summary>Wire values compared by meaning: 1 equals 1.0, but true never equals 1.</summary>
        private static bool ValuesEqual(object a, object b)
        {
            if (a is bool || b is bool)
            {
                return a is bool ab && b is bool bb && ab == bb;
            }
            if (a is long la && b is long lb)
            {
                return la == lb;
            }
            return Convert.ToDouble(a, CultureInfo.InvariantCulture) == Convert.ToDouble(b, CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// Writes a wire value (bool, long or double) at the target, starting
        /// from <paramref name="root"/>, after turning it into the game's type.
        /// Returns the value that was there before, as the game had it.
        /// </summary>
        public object? Write(ResolvedTarget target, object? root, object wireValue)
        {
            List<Slot> slots = Walk(target.Type, target.Path, target.First, root);
            Slot leaf = slots[slots.Count - 1];
            object? old = leaf.Value;
            object converted = ToGameValue(wireValue, leaf.DeclaredType, old, leaf.Where);
            WriteSlots(slots, converted);
            return old;
        }

        /// <summary>The value at the target from <paramref name="root"/>, as the game has it.</summary>
        public object? Current(ResolvedTarget target, object? root)
        {
            List<Slot> slots = Walk(target.Type, target.Path, target.First, root);
            return slots[slots.Count - 1].Value;
        }

        /// <summary>Puts back a value that <see cref="Write"/> returned, as it is.</summary>
        public void Restore(ResolvedTarget target, object? root, object? original)
        {
            if (root != null && _world.IsDestroyed(root))
            {
                return;
            }
            List<Slot> slots = Walk(target.Type, target.Path, target.First, root);
            WriteSlots(slots, original);
        }

        /// <summary>True for an instance the game has destroyed since it was found.</summary>
        public bool IsGone(object? root) => root != null && _world.IsDestroyed(root);

        /// <summary>
        /// Follows the path from <paramref name="root"/> and returns every step,
        /// so a write can also reach the end of the path and put structs back.
        /// </summary>
        private List<Slot> Walk(Type type, TargetPath path, MemberInfo firstMember, object? root)
        {
            var slots = new List<Slot>();
            PathSegment first = path.Segments[0];
            string where = type.Name + "." + first.Member;
            object? current = GetValue(firstMember, root, where);
            slots.Add(Slot.ForMember(firstMember, root, current, where));
            current = ApplyIndexes(current, first, ref where, slots);

            for (int i = 1; i < path.Segments.Count; i++)
            {
                PathSegment segment = path.Segments[i];
                object owner = _world.AsActualType(RequireObject(current, where));
                MemberInfo member = FindNestedMember(owner.GetType(), segment.Member);
                where += "." + segment.Member;
                current = GetValue(member, owner, where);
                slots.Add(Slot.ForMember(member, owner, current, where));
                current = ApplyIndexes(current, segment, ref where, slots);
            }
            return slots;
        }

        /// <summary>
        /// Writes the end of the path. A struct along the way is a copy, so
        /// each changed struct is written back into its owner too.
        /// </summary>
        private static void WriteSlots(List<Slot> slots, object? value)
        {
            int last = slots.Count - 1;
            slots[last].Set(value);
            for (int i = last - 1; i >= 0; i--)
            {
                object? box = slots[i].Value;
                if (box == null || !box.GetType().IsValueType)
                {
                    break;
                }
                slots[i].Set(box);
            }
        }

        /// <summary>A wire value as the game's own type, or a <c>wrong-type</c> error.</summary>
        private static object ToGameValue(object wire, Type declared, object? current, string where)
        {
            Type type = declared;
            if ((type == typeof(object) || type.IsInterface) && current != null)
            {
                type = current.GetType();
            }
            type = Nullable.GetUnderlyingType(type) ?? type;

            if (type == typeof(bool))
            {
                if (wire is bool)
                {
                    return wire;
                }
                throw new ProtocolException(ErrorCodes.WrongType, where + " is true or false, so it needs true or false.");
            }
            if (type.IsEnum)
            {
                throw new ProtocolException(ErrorCodes.WrongType,
                    where + " is an enum (" + type.Name + "), which Zazam cannot write yet.");
            }
            if (IsInteger(type))
            {
                if (!(wire is long whole))
                {
                    throw new ProtocolException(ErrorCodes.WrongType,
                        where + " is a whole number (" + type.Name + "), so it needs a whole number.");
                }
                try
                {
                    return Convert.ChangeType(whole, type, CultureInfo.InvariantCulture);
                }
                catch (OverflowException)
                {
                    throw new ProtocolException(ErrorCodes.WrongType,
                        where + " is a " + type.Name + ", and " + whole.ToString(CultureInfo.InvariantCulture) + " does not fit in it.");
                }
            }
            if (type == typeof(float) || type == typeof(double))
            {
                double number;
                if (wire is long l)
                {
                    number = l;
                }
                else if (wire is double d)
                {
                    number = d;
                }
                else
                {
                    throw new ProtocolException(ErrorCodes.WrongType, where + " is a number, so it needs a number.");
                }
                if (type == typeof(double))
                {
                    return number;
                }
                if (Math.Abs(number) > float.MaxValue)
                {
                    throw new ProtocolException(ErrorCodes.WrongType, where + " is a Single, and the number is too large for it.");
                }
                return (float)number;
            }
            throw new ProtocolException(ErrorCodes.WrongType,
                where + " is a " + TypeName(type) + ". Zazam can write true or false values, whole numbers and decimal numbers.");
        }

        /// <summary>One step of a path: where a value lives, so it can be read and written.</summary>
        private sealed class Slot
        {
            private readonly MemberInfo? _member;
            private readonly object? _owner;
            private readonly object? _key;
            private readonly Indexer? _indexer;

            private Slot(MemberInfo? member, object? owner, object? key, object? value, Type declaredType, string where, Indexer? indexer = null)
            {
                _member = member;
                _owner = owner;
                _key = key;
                _indexer = indexer;
                Value = value;
                DeclaredType = declaredType;
                Where = where;
            }

            /// <summary>The value read on the way down. For a struct, the box that later steps change.</summary>
            public object? Value { get; }
            public Type DeclaredType { get; }
            public string Where { get; }

            public static Slot ForMember(MemberInfo member, object? owner, object? value, string where)
            {
                Type declared = member is FieldInfo f ? f.FieldType : ((PropertyInfo)member).PropertyType;
                return new Slot(member, owner, null, value, declared, where);
            }

            public static Slot ForIndex(object collection, object key, object? value, Type declaredType, string where)
            {
                return new Slot(null, collection, key, value, declaredType, where);
            }

            /// <summary>A position or key reached through the collection's own indexer (IL2CPP collections).</summary>
            public static Slot ForIndexer(object collection, Indexer indexer, object key, object? value, string where)
            {
                return new Slot(null, collection, key, value, indexer.Get.ReturnType, where, indexer);
            }

            public void Set(object? value)
            {
                try
                {
                    switch (_member)
                    {
                        case FieldInfo field:
                            if (field.IsLiteral || (field.IsInitOnly && field.IsStatic))
                            {
                                throw new ProtocolException(ErrorCodes.WrongType, Where + " is a constant, so it cannot be changed.");
                            }
                            field.SetValue(_owner, value);
                            return;
                        case PropertyInfo property:
                            MethodInfo? setter = property.GetSetMethod(true);
                            if (setter == null)
                            {
                                throw new ProtocolException(ErrorCodes.WrongType, Where + " can only be read, not changed.");
                            }
                            setter.Invoke(setter.IsStatic ? null : _owner, new[] { value });
                            return;
                    }
                    if (_indexer != null)
                    {
                        if (_indexer.Set == null)
                        {
                            throw new ProtocolException(ErrorCodes.WrongType, Where + " can only be read, not changed.");
                        }
                        _indexer.Set.Invoke(_owner, new[] { _key, value });
                    }
                    else if (_owner is IDictionary dictionary)
                    {
                        dictionary[_key!] = value;
                    }
                    else
                    {
                        ((IList)_owner!)[(int)_key!] = value;
                    }
                }
                catch (TargetInvocationException e)
                {
                    // The game's own property setter threw.
                    string inner = e.InnerException?.GetType().Name ?? "an exception";
                    throw new ProtocolException(ErrorCodes.Internal, "Writing " + Where + " failed inside the game (" + inner + ").");
                }
                catch (NotSupportedException)
                {
                    throw new ProtocolException(ErrorCodes.WrongType, Where + " can only be read, not changed.");
                }
                catch (ArgumentException)
                {
                    throw new ProtocolException(ErrorCodes.WrongType, Where + " does not take that kind of value.");
                }
            }
        }

        /// <summary>
        /// The first member of the path: a field or a readable, non-indexer
        /// property called <paramref name="name"/> on the type or one of its base
        /// classes, including private ones, that matches the scope.
        /// </summary>
        private static MemberInfo FindMember(Type type, string name, bool isStatic)
        {
            BindingFlags flags = AnyAccess | (isStatic ? BindingFlags.Static : BindingFlags.Instance);
            MemberInfo? found = FindDeclared(type, name, flags);
            if (found != null)
            {
                return found;
            }

            // Not found as asked: explain the most likely mistake.
            BindingFlags other = AnyAccess | (isStatic ? BindingFlags.Instance : BindingFlags.Static);
            if (FindDeclared(type, name, other) != null)
            {
                throw new ProtocolException(ErrorCodes.MemberNotFound, isStatic
                    ? type.Name + "." + name + " is not static, so it needs scope all or local-player."
                    : type.Name + "." + name + " is static, so it needs scope static.");
            }
            throw MemberNotFound(type, name);
        }

        /// <summary>
        /// A member deeper in the path. Scope only applies to the first member,
        /// so here a static member is fine too.
        /// </summary>
        private static MemberInfo FindNestedMember(Type type, string name)
        {
            MemberInfo? found = FindDeclared(type, name, AnyAccess | BindingFlags.Instance)
                ?? FindDeclared(type, name, AnyAccess | BindingFlags.Static);
            if (found != null)
            {
                return found;
            }
            throw MemberNotFound(type, name);
        }

        private static ProtocolException MemberNotFound(Type type, string name)
        {
            string message = TypeName(type) + " has no field or property called \"" + name + "\".";
            string? suggestion = SimilarName(type, name);
            if (suggestion != null)
            {
                message += " Did you mean \"" + suggestion + "\"?";
            }
            return new ProtocolException(ErrorCodes.MemberNotFound, message);
        }

        private static MemberInfo? FindDeclared(Type type, string name, BindingFlags flags)
        {
            for (Type? t = type; t != null; t = t.BaseType)
            {
                FieldInfo? field = t.GetField(name, flags);
                if (field != null)
                {
                    return field;
                }
                foreach (PropertyInfo property in t.GetProperties(flags))
                {
                    if (property.Name == name && property.GetIndexParameters().Length == 0 && property.GetGetMethod(true) != null)
                    {
                        return property;
                    }
                }
            }
            return null;
        }

        /// <summary>A member whose name differs only in letter case, if there is one.</summary>
        private static string? SimilarName(Type type, string name)
        {
            BindingFlags flags = AnyAccess | BindingFlags.Instance | BindingFlags.Static;
            for (Type? t = type; t != null; t = t.BaseType)
            {
                foreach (MemberInfo member in t.GetFields(flags).Cast<MemberInfo>().Concat(t.GetProperties(flags)))
                {
                    if (string.Equals(member.Name, name, StringComparison.OrdinalIgnoreCase))
                    {
                        return member.Name;
                    }
                }
            }
            return null;
        }

        private static object? GetValue(MemberInfo member, object? owner, string where)
        {
            try
            {
                return member is FieldInfo field
                    ? field.GetValue(owner)
                    : ((PropertyInfo)member).GetValue(owner, null);
            }
            catch (TargetInvocationException e)
            {
                // The game's own property getter threw.
                string inner = e.InnerException?.GetType().Name ?? "an exception";
                throw new ProtocolException(ErrorCodes.Internal, "Reading " + where + " failed inside the game (" + inner + ").");
            }
        }

        private object RequireObject(object? value, string where)
        {
            if (value == null || _world.IsDestroyed(value))
            {
                throw new ProtocolException(ErrorCodes.NoInstance, where + " is empty right now.");
            }
            return value;
        }

        private object? ApplyIndexes(object? current, PathSegment segment, ref string where, List<Slot> slots)
        {
            foreach (PathIndex index in segment.Indexes)
            {
                object collection = _world.AsActualType(RequireObject(current, where));
                string at = where + "[" + index.Text + "]";
                Slot slot = ApplyIndex(collection, index, where, at);
                slots.Add(slot);
                current = slot.Value;
                where = at;
            }
            return current;
        }

        /// <summary>Looks up a dictionary key or a list position.</summary>
        private static Slot ApplyIndex(object collection, PathIndex index, string where, string at)
        {
            if (collection is IDictionary dictionary)
            {
                object key = ConvertKey(index, DictionaryKeyType(collection.GetType()), where);
                if (!dictionary.Contains(key))
                {
                    throw new ProtocolException(ErrorCodes.MemberNotFound, where + " has no key \"" + index.Text + "\".");
                }
                return Slot.ForIndex(collection, key, dictionary[key], CollectionValueType(collection.GetType(), typeof(IDictionary<,>), 1), at);
            }
            if (collection is IList list)
            {
                if (!index.IsNumber)
                {
                    throw new ProtocolException(ErrorCodes.WrongType, where + " is a list, so [" + index.Text + "] must be a number.");
                }
                if (!int.TryParse(index.Text, NumberStyles.None, CultureInfo.InvariantCulture, out int position) || position >= list.Count)
                {
                    throw new ProtocolException(ErrorCodes.MemberNotFound,
                        where + " has " + list.Count + " items, so [" + index.Text + "] is past the end.");
                }
                Type element = collection.GetType().IsArray
                    ? collection.GetType().GetElementType()!
                    : CollectionValueType(collection.GetType(), typeof(IList<>), 0);
                return Slot.ForIndex(collection, position, list[position], element, at);
            }
            Slot? reflected = ApplyIndexer(collection, index, where, at);
            if (reflected != null)
            {
                return reflected;
            }
            throw new ProtocolException(ErrorCodes.WrongType,
                where + " is a " + TypeName(collection.GetType()) + ", which cannot be indexed with [ ].");
        }

        /// <summary>
        /// A collection that is not a .NET list or dictionary but has the same
        /// shape: an indexer, and <c>ContainsKey</c> or <c>Count</c>. IL2CPP
        /// games hand out their lists, dictionaries and arrays like this
        /// (<c>Il2CppSystem.Collections.Generic.List</c>, say). Null when the
        /// collection has no such shape.
        /// </summary>
        private static Slot? ApplyIndexer(object collection, PathIndex index, string where, string at)
        {
            Type type = collection.GetType();
            MethodInfo? containsKey = FindMethod(type, "ContainsKey", 1);
            if (containsKey != null)
            {
                Type keyType = containsKey.GetParameters()[0].ParameterType;
                Indexer? byKey = Indexer.Find(type, keyType);
                if (byKey == null)
                {
                    return null;
                }
                object key = ConvertKey(index, keyType, where);
                if (!(Invoke(containsKey, collection, new[] { key }, where) is bool found) || !found)
                {
                    throw new ProtocolException(ErrorCodes.MemberNotFound, where + " has no key \"" + index.Text + "\".");
                }
                return Slot.ForIndexer(collection, byKey, key, Invoke(byKey.Get, collection, new[] { key }, where), at);
            }

            Indexer? byPosition = Indexer.Find(type, typeof(int));
            MethodInfo? count = FindMethod(type, "get_Count", 0) ?? FindMethod(type, "get_Length", 0);
            if (byPosition == null || count == null || !IsInteger(count.ReturnType))
            {
                return null;
            }
            if (!index.IsNumber)
            {
                throw new ProtocolException(ErrorCodes.WrongType, where + " is a list, so [" + index.Text + "] must be a number.");
            }
            long size = Convert.ToInt64(Invoke(count, collection, Array.Empty<object>(), where), CultureInfo.InvariantCulture);
            if (!int.TryParse(index.Text, NumberStyles.None, CultureInfo.InvariantCulture, out int position) || position >= size)
            {
                throw new ProtocolException(ErrorCodes.MemberNotFound,
                    where + " has " + size.ToString(CultureInfo.InvariantCulture) + " items, so [" + index.Text + "] is past the end.");
            }
            return Slot.ForIndexer(collection, byPosition, position, Invoke(byPosition.Get, collection, new object[] { position }, where), at);
        }

        private static MethodInfo? FindMethod(Type type, string name, int parameters)
        {
            foreach (MethodInfo method in type.GetMethods(BindingFlags.Public | BindingFlags.Instance))
            {
                if (method.Name == name && method.GetParameters().Length == parameters && !method.IsGenericMethodDefinition)
                {
                    return method;
                }
            }
            return null;
        }

        /// <summary>
        /// A collection's <c>get_Item</c> and <c>set_Item</c> methods: what a C#
        /// indexer compiles to, found by method so it also works where IL2CPP's
        /// generated classes have the methods but no indexer property.
        /// </summary>
        private sealed class Indexer
        {
            private Indexer(MethodInfo get, MethodInfo? set)
            {
                Get = get;
                Set = set;
            }

            public MethodInfo Get { get; }

            /// <summary>Null for a collection whose items cannot be replaced.</summary>
            public MethodInfo? Set { get; }

            public static Indexer? Find(Type type, Type keyType)
            {
                MethodInfo? get = null;
                MethodInfo? set = null;
                foreach (MethodInfo method in type.GetMethods(BindingFlags.Public | BindingFlags.Instance))
                {
                    ParameterInfo[] parameters = method.GetParameters();
                    if (parameters.Length == 0 || parameters[0].ParameterType != keyType || method.IsGenericMethodDefinition)
                    {
                        continue;
                    }
                    if (method.Name == "get_Item" && parameters.Length == 1)
                    {
                        get = method;
                    }
                    else if (method.Name == "set_Item" && parameters.Length == 2)
                    {
                        set = method;
                    }
                }
                return get == null ? null : new Indexer(get, set);
            }
        }

        private static object? Invoke(MethodInfo method, object owner, object?[] arguments, string where)
        {
            try
            {
                return method.Invoke(owner, arguments);
            }
            catch (TargetInvocationException e)
            {
                string inner = e.InnerException?.GetType().Name ?? "an exception";
                throw new ProtocolException(ErrorCodes.Internal, "Reading " + where + " failed inside the game (" + inner + ").");
            }
        }

        /// <summary>The <paramref name="argument"/>th type argument of the generic interface, or object.</summary>
        private static Type CollectionValueType(Type type, Type genericInterface, int argument)
        {
            foreach (Type i in type.GetInterfaces())
            {
                if (i.IsGenericType && i.GetGenericTypeDefinition() == genericInterface)
                {
                    return i.GetGenericArguments()[argument];
                }
            }
            return typeof(object);
        }

        private static Type DictionaryKeyType(Type type)
        {
            foreach (Type i in type.GetInterfaces())
            {
                if (i.IsGenericType && i.GetGenericTypeDefinition() == typeof(IDictionary<,>))
                {
                    return i.GetGenericArguments()[0];
                }
            }
            return typeof(object);
        }

        /// <summary>Turns the text in [ ] into the dictionary's key type.</summary>
        private static object ConvertKey(PathIndex index, Type keyType, string where)
        {
            if (keyType == typeof(string) || keyType == typeof(object))
            {
                return index.Text;
            }
            if (keyType.IsEnum)
            {
                // Names only: Enum.Parse would also take numbers and lists like "A,B".
                foreach (string name in Enum.GetNames(keyType))
                {
                    if (name == index.Text)
                    {
                        return Enum.Parse(keyType, name);
                    }
                }
                throw new ProtocolException(ErrorCodes.MemberNotFound,
                    where + " uses " + keyType.Name + " keys, which have no value called \"" + index.Text + "\".");
            }
            if (IsInteger(keyType))
            {
                if (index.IsNumber && long.TryParse(index.Text, NumberStyles.None, CultureInfo.InvariantCulture, out long number))
                {
                    try
                    {
                        return Convert.ChangeType(number, keyType, CultureInfo.InvariantCulture);
                    }
                    catch (OverflowException)
                    {
                        // Falls through to the error below.
                    }
                }
                throw new ProtocolException(ErrorCodes.WrongType,
                    where + " uses " + keyType.Name + " keys, and \"" + index.Text + "\" is not one.");
            }
            throw new ProtocolException(ErrorCodes.WrongType,
                where + " uses " + TypeName(keyType) + " keys, which a path cannot name.");
        }

        private static bool IsInteger(Type t) =>
            t == typeof(int) || t == typeof(long) || t == typeof(short) || t == typeof(byte)
            || t == typeof(uint) || t == typeof(ulong) || t == typeof(ushort) || t == typeof(sbyte);

        /// <summary>
        /// The value as one of the protocol's types: bool, long (all whole
        /// numbers), float or double.
        /// </summary>
        private object ToWireValue(object? value, string where)
        {
            if (value == null || _world.IsDestroyed(value))
            {
                throw new ProtocolException(ErrorCodes.NoInstance, where + " is empty right now.");
            }
            switch (value)
            {
                case bool b:
                    return b;
                case int _:
                case long _:
                case short _:
                case byte _:
                case uint _:
                case ushort _:
                case sbyte _:
                    if (value.GetType().IsEnum)
                    {
                        break;
                    }
                    return Convert.ToInt64(value, CultureInfo.InvariantCulture);
                case ulong u:
                    if (u <= long.MaxValue)
                    {
                        return (long)u;
                    }
                    throw new ProtocolException(ErrorCodes.WrongType, where + " is larger than Zazam can show.");
                case float f:
                    if (float.IsNaN(f) || float.IsInfinity(f))
                    {
                        throw new ProtocolException(ErrorCodes.WrongType, where + " is not a finite number.");
                    }
                    return f;
                case double d:
                    if (double.IsNaN(d) || double.IsInfinity(d))
                    {
                        throw new ProtocolException(ErrorCodes.WrongType, where + " is not a finite number.");
                    }
                    return d;
            }
            if (value.GetType().IsEnum)
            {
                // A game mode (The Forest's GameSetup.Mode) reads as its
                // number, so a multiplayer check can compare it.
                try
                {
                    return Convert.ToInt64(value, CultureInfo.InvariantCulture);
                }
                catch (OverflowException)
                {
                    throw new ProtocolException(ErrorCodes.WrongType, where + " is larger than Zazam can show.");
                }
            }
            throw new ProtocolException(ErrorCodes.WrongType,
                where + " is a " + TypeName(value.GetType()) + ". Zazam can read true or false values, whole numbers and decimal numbers.");
        }

        /// <summary>A short readable name such as <c>List&lt;Int32&gt;</c>.</summary>
        private static string TypeName(Type type)
        {
            if (!type.IsGenericType)
            {
                return type.Name;
            }
            string name = type.Name;
            int tick = name.IndexOf('`');
            if (tick >= 0)
            {
                name = name.Substring(0, tick);
            }
            return name + "<" + string.Join(", ", type.GetGenericArguments().Select(TypeName)) + ">";
        }
    }
}
