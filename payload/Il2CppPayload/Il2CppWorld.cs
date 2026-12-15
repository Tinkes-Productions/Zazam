using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.InteropServices;
using BepInEx.Logging;
using Il2CppInterop.Runtime;
using Il2CppInterop.Runtime.InteropTypes;
using Zazam.PayloadCore;

namespace Zazam.Il2CppPayload
{
    /// <summary>
    /// Unity's view of an IL2CPP game for <see cref="TargetReader"/>.
    /// </summary>
    /// <remarks>
    /// Unity is reached with reflection on the classes BepInEx generated for
    /// this game, not with compiled calls. Games strip Unity methods they do
    /// not use, and they differ between Unity versions, so each call has
    /// fallbacks, and a missing one is an error message instead of a plugin
    /// that does not load at all.
    /// </remarks>
    internal sealed class Il2CppWorld : IGameWorld
    {
        private const BindingFlags PublicStatic = BindingFlags.Public | BindingFlags.Static;

        private readonly TypeLookup _types;
        private readonly Type? _unityObject;
        private readonly MethodInfo? _findObjectsOfType;
        private readonly MethodInfo? _findObjectsByType;
        private readonly MethodInfo? _getInstanceId;
        private readonly MethodInfo? _equality;
        private readonly Dictionary<IntPtr, Type?> _actualTypes = new Dictionary<IntPtr, Type?>();

        public Il2CppWorld(TypeLookup types)
        {
            _types = types;
            _unityObject = UnityType("UnityEngine.Object");
            if (_unityObject == null)
            {
                return;
            }
            Type? il2CppType = _unityObject.BaseType?.Assembly.GetType("Il2CppSystem.Type");
            foreach (MethodInfo method in _unityObject.GetMethods(PublicStatic))
            {
                ParameterInfo[] parameters = method.GetParameters();
                if (method.Name == "FindObjectsOfType" && !method.IsGenericMethodDefinition
                    && parameters.Length == 1 && parameters[0].ParameterType == il2CppType)
                {
                    _findObjectsOfType = method;
                }
                // Unity 2021.3.18 and newer, and the only one left in some Unity 6 games.
                else if (method.Name == "FindObjectsByType" && !method.IsGenericMethodDefinition
                    && parameters.Length == 2 && parameters[0].ParameterType == il2CppType && parameters[1].ParameterType.IsEnum)
                {
                    _findObjectsByType = method;
                }
                else if (method.Name == "op_Equality" && parameters.Length == 2)
                {
                    _equality = method;
                }
            }
            _getInstanceId = _unityObject.GetMethod("GetInstanceID", BindingFlags.Public | BindingFlags.Instance, null, Type.EmptyTypes, null);
        }

        /// <summary>The game's Unity version, or "unknown" if Unity does not say.</summary>
        public static string UnityVersion()
        {
            try
            {
                PropertyInfo? version = UnityType("UnityEngine.Application")?.GetProperty("unityVersion", PublicStatic);
                return version?.GetValue(null) as string ?? "unknown";
            }
            catch (Exception)
            {
                return "unknown";
            }
        }

        private static Type? UnityType(string name)
        {
            try
            {
                return Type.GetType(name + ", UnityEngine.CoreModule", false);
            }
            catch (Exception)
            {
                return null;
            }
        }

        public bool CanListInstances(Type type) => _unityObject != null && _unityObject.IsAssignableFrom(type);

        public IReadOnlyList<object> FindInstances(Type type)
        {
            if (_unityObject == null || !_unityObject.IsAssignableFrom(type))
            {
                throw new ProtocolException(ErrorCodes.WrongType,
                    type.Name + " is not a Unity object, so its instances cannot be listed. Use scope static and a path from a static field.");
            }
            object il2CppType = Il2CppTypeOf(type);
            object? found;
            if (_findObjectsOfType != null)
            {
                found = Call(_findObjectsOfType, il2CppType);
            }
            else if (_findObjectsByType != null)
            {
                // FindObjectsSortMode.None: the list is sorted below anyway.
                found = Call(_findObjectsByType, il2CppType, Enum.ToObject(_findObjectsByType.GetParameters()[1].ParameterType, 0));
            }
            else
            {
                throw new ProtocolException(ErrorCodes.Internal,
                    "This game's Unity has no way to list objects that Zazam knows. Use scope static and a path from a static field.");
            }

            var live = new List<KeyValuePair<int, object>>();
            if (found is IEnumerable all)
            {
                foreach (object? item in all)
                {
                    if (item is Il2CppObjectBase native && !IsDestroyed(native))
                    {
                        // The list holds UnityEngine.Object; the path needs the class itself.
                        object typed = native.GetType() == type ? native : Activator.CreateInstance(type, native.Pointer)!;
                        live.Add(new KeyValuePair<int, object>(InstanceId(native), typed));
                    }
                }
            }
            // Unity does not promise an order; instance ids give a stable one.
            live.Sort((a, b) => a.Key.CompareTo(b.Key));
            return live.ConvertAll(pair => pair.Value);
        }

        /// <summary>
        /// <c>Il2CppType.From(type)</c>. Called with reflection because its
        /// result is a class of the game's generated Il2Cppmscorlib, which the
        /// plugin is not compiled against.
        /// </summary>
        private static object Il2CppTypeOf(Type type)
        {
            MethodInfo from = typeof(Il2CppType).GetMethod("From", PublicStatic, null, new[] { typeof(Type) }, null)
                ?? throw new ProtocolException(ErrorCodes.Internal, "This BepInEx has no Il2CppType.From.");
            return from.Invoke(null, new object[] { type })
                ?? throw new ProtocolException(ErrorCodes.WrongType, type.Name + " is not known to IL2CPP.");
        }

        private int InstanceId(object obj)
        {
            try
            {
                return _getInstanceId?.Invoke(obj, null) is int id ? id : 0;
            }
            catch (TargetInvocationException)
            {
                return 0;
            }
        }

        private static object? Call(MethodInfo method, params object[] arguments)
        {
            try
            {
                return method.Invoke(null, arguments);
            }
            catch (TargetInvocationException e)
            {
                string inner = e.InnerException?.GetType().Name ?? "an exception";
                throw new ProtocolException(ErrorCodes.Internal, "Unity could not list the objects (" + inner + ").");
            }
        }

        /// <summary>
        /// A Unity object that the game has destroyed, or a native object that
        /// IL2CPP has already freed.
        /// </summary>
        public bool IsDestroyed(object obj)
        {
            if (!(obj is Il2CppObjectBase native))
            {
                return false;
            }
            if (native.WasCollected || native.Pointer == IntPtr.Zero)
            {
                return true;
            }
            if (_equality == null || _unityObject == null || !_unityObject.IsInstanceOfType(obj))
            {
                return false;
            }
            try
            {
                // Unity's own == says a destroyed object equals null.
                return _equality.Invoke(null, new[] { obj, null }) is bool equalsNull && equalsNull;
            }
            catch (TargetInvocationException)
            {
                return true;
            }
        }

        /// <summary>
        /// IL2CPP hands out an object as the class of the field it was read
        /// from. This asks IL2CPP for the object's real class and wraps the same
        /// object in that class, so its own fields can be found.
        /// </summary>
        public object AsActualType(object obj)
        {
            if (!(obj is Il2CppObjectBase native) || native.Pointer == IntPtr.Zero)
            {
                return obj;
            }
            IntPtr nativeClass = IL2CPP.il2cpp_object_get_class(native.Pointer);
            if (nativeClass == IntPtr.Zero)
            {
                return obj;
            }
            if (!_actualTypes.TryGetValue(nativeClass, out Type? actual))
            {
                actual = ManagedClass(nativeClass);
                _actualTypes[nativeClass] = actual;
            }
            if (actual == null || actual == obj.GetType() || !obj.GetType().IsAssignableFrom(actual))
            {
                return obj;
            }
            try
            {
                return Activator.CreateInstance(actual, native.Pointer) ?? obj;
            }
            catch (Exception)
            {
                return obj;
            }
        }

        /// <summary>The generated C# class for a native IL2CPP class, if there is exactly one.</summary>
        private Type? ManagedClass(IntPtr nativeClass)
        {
            string? name = NativeName(nativeClass);
            if (name == null)
            {
                return null;
            }
            try
            {
                return _types.Find(name);
            }
            catch (ProtocolException)
            {
                // Generic, unknown or ambiguous: keep the declared class.
                return null;
            }
        }

        /// <summary><c>Namespace.Outer.Inner</c> for a native class.</summary>
        private static string? NativeName(IntPtr nativeClass)
        {
            string? name = Marshal.PtrToStringUTF8(IL2CPP.il2cpp_class_get_name(nativeClass));
            if (string.IsNullOrEmpty(name))
            {
                return null;
            }
            IntPtr outer = IL2CPP.il2cpp_class_get_declaring_type(nativeClass);
            if (outer != IntPtr.Zero)
            {
                string? outerName = NativeName(outer);
                return outerName == null ? null : outerName + "." + name;
            }
            string? space = Marshal.PtrToStringUTF8(IL2CPP.il2cpp_class_get_namespace(nativeClass));
            return string.IsNullOrEmpty(space) ? name : space + "." + name;
        }
    }

    /// <summary>
    /// The game's generated assemblies. BepInEx loads them only when a plugin
    /// uses them, so the game's own classes (Assembly-CSharp) are not loaded
    /// until Zazam asks for them. The first lookup loads everything in
    /// BepInEx\interop.
    /// </summary>
    internal sealed class InteropAssemblies
    {
        private readonly string _directory;
        private readonly ManualLogSource _log;
        private bool _loaded;

        public InteropAssemblies(string directory, ManualLogSource log)
        {
            _directory = directory;
            _log = log;
        }

        public IReadOnlyList<Assembly> All()
        {
            if (!_loaded)
            {
                _loaded = true;
                LoadInterop();
            }
            return AppDomain.CurrentDomain.GetAssemblies();
        }

        private void LoadInterop()
        {
            if (!Directory.Exists(_directory))
            {
                _log.LogWarning("Zazam did not find " + _directory + ". Only classes that are already loaded can be used.");
                return;
            }
            var loaded = new HashSet<string>(
                AppDomain.CurrentDomain.GetAssemblies().Select(a => a.GetName().Name ?? ""),
                StringComparer.OrdinalIgnoreCase);
            int failed = 0;
            foreach (string file in Directory.GetFiles(_directory, "*.dll"))
            {
                if (loaded.Contains(Path.GetFileNameWithoutExtension(file)))
                {
                    continue;
                }
                try
                {
                    Assembly.LoadFrom(file);
                }
                catch (Exception)
                {
                    failed++;
                }
            }
            if (failed > 0)
            {
                _log.LogWarning("Zazam could not load " + failed + " of the game's generated assemblies. Their classes cannot be used.");
            }
        }
    }
}
