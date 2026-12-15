using System;

// Only the shape the compiler needs. The real classes come from the game.
// Nothing here ever runs: the bodies only have to compile.
namespace UnityEngine
{
    [Flags]
    public enum HideFlags
    {
        None = 0,
        HideInHierarchy = 1,
        HideInInspector = 2,
        DontSaveInEditor = 4,
        NotEditable = 8,
        DontSaveInBuild = 16,
        DontUnloadUnusedAsset = 32,
        DontSave = 52,
        HideAndDontSave = 61,
    }

    public class Object
    {
        public HideFlags hideFlags
        {
            get => throw new NotImplementedException();
            set => throw new NotImplementedException();
        }

        public int GetInstanceID() => throw new NotImplementedException();

        public static void DontDestroyOnLoad(Object target) => throw new NotImplementedException();

        public static Object[] FindObjectsOfType(Type type) => throw new NotImplementedException();

        public static bool operator ==(Object? x, Object? y) => throw new NotImplementedException();

        public static bool operator !=(Object? x, Object? y) => throw new NotImplementedException();

        public override bool Equals(object? other) => throw new NotImplementedException();

        public override int GetHashCode() => throw new NotImplementedException();
    }

    public class Component : Object
    {
    }

    public class Behaviour : Component
    {
    }

    public class MonoBehaviour : Behaviour
    {
    }

    public sealed class GameObject : Object
    {
        public GameObject(string name) => throw new NotImplementedException();

        public T AddComponent<T>() where T : Component => throw new NotImplementedException();
    }

    public class Application
    {
        public static string unityVersion => throw new NotImplementedException();
    }
}
