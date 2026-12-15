using System;
using Il2CppInterop.Runtime.InteropTypes;

// Only the shape the compiler needs. The real classes come from the game.
namespace UnityEngine
{
    public class Object : Il2CppObjectBase
    {
        public Object(IntPtr pointer) : base(pointer)
        {
        }
    }

    public class Component : Object
    {
        public Component(IntPtr pointer) : base(pointer)
        {
        }
    }

    public class Behaviour : Component
    {
        public Behaviour(IntPtr pointer) : base(pointer)
        {
        }
    }

    public class MonoBehaviour : Behaviour
    {
        public MonoBehaviour(IntPtr pointer) : base(pointer)
        {
        }
    }
}
