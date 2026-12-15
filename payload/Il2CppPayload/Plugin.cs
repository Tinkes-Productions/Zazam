using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using BepInEx;
using BepInEx.Logging;
using BepInEx.Unity.IL2CPP;
using Zazam.PayloadCore;

namespace Zazam.Il2CppPayload
{
    /// <summary>
    /// BepInEx 6 entry point for Unity IL2CPP games. Does nothing in the game
    /// until the Zazam app connects; it only opens the pipe and waits. Speaks
    /// the same protocol as MonoPayload, so the app does not need to know
    /// which kind of game it is talking to.
    /// </summary>
    [BepInPlugin(Guid, "Zazam", Version)]
    public sealed class Plugin : BasePlugin
    {
        public const string Guid = "fi.tinkes.zazam";

        /// <summary>Same version as the Rust workspace.</summary>
        public const string Version = "0.1.0";

        public override void Load()
        {
            try
            {
                Host.Start(Log);
                // BepInEx registers the class with IL2CPP and puts it on its
                // own hidden object that survives scene changes.
                AddComponent<Runner>();
            }
            catch (Exception e)
            {
                Log.LogError("Zazam could not start: " + e.GetType().Name + ": " + e.Message);
            }
        }
    }

    /// <summary>
    /// Unity calls this every frame. It only forwards to <see cref="Host"/>:
    /// a class that IL2CPP knows about should not carry managed-only members.
    /// </summary>
    public sealed class Runner : UnityEngine.MonoBehaviour
    {
        public Runner(IntPtr pointer) : base(pointer)
        {
        }

        private void Update() => Host.Frame();

        private void OnApplicationQuit() => Host.Stop();

        private void OnDestroy() => Host.Stop();
    }

    /// <summary>
    /// Owns the pipe and runs the app's requests on Unity's main thread, a few
    /// per frame. The same work as MonoPayload's Runner.
    /// </summary>
    internal static class Host
    {
        private const int RequestsPerFrame = 8;

        private static readonly MainThreadQueue Queue = new MainThreadQueue();
        private static ManualLogSource? _log;
        private static PipeServer? _server;
        private static TargetReader? _reader;
        private static GameChanges? _changes;
        // The connection being served. Only the pipe thread uses it.
        private static Session? _current;
        private static string _unityVersion = "";
        private static int _pid;

        public static void Start(ManualLogSource log)
        {
            _log = log;
            _pid = Process.GetCurrentProcess().Id;
            _unityVersion = Il2CppWorld.UnityVersion();
            var assemblies = new InteropAssemblies(Path.Combine(Paths.BepInExRootPath, "interop"), log);
            var types = new TypeLookup(assemblies.All);
            _reader = new TargetReader(types, new Il2CppWorld(types));
            _changes = new GameChanges(_reader);
            try
            {
                _server = new PipeServer(PipeName.For(_pid), NewSession, message => log.LogWarning(message), ConnectionEnded);
                log.LogInfo("Zazam is ready and waiting for the app.");
            }
            catch (Exception e)
            {
                log.LogError("Zazam could not open its pipe (" + e.Message + "). Is the plugin installed twice?");
            }
        }

        /// <summary>
        /// A handler for one app connection. Runs on the pipe thread and hands
        /// each request to the main thread.
        /// </summary>
        private static PipeServer.Handler NewSession()
        {
            var session = new Session(() => TokenFile.TakeFromAnyFolder(_pid), _reader!, _changes!, Plugin.Version, _unityVersion);
            _current = session;
            PipeServer server = _server!;
            return (string line, out bool endSession) =>
            {
                var result = Queue.Run(() =>
                {
                    string reply = session.Handle(line, out bool end);
                    return new KeyValuePair<string, bool>(reply, end);
                }, () => server.Stopping);
                endSession = result.Value;
                return result.Key;
            };
        }

        /// <summary>
        /// The app has gone, maybe without saying unload (it crashed, say):
        /// put the game back on the main thread.
        /// </summary>
        private static void ConnectionEnded()
        {
            Session? session = _current;
            _current = null;
            PipeServer? server = _server;
            if (session == null || server == null)
            {
                return;
            }
            try
            {
                Queue.Run(() =>
                {
                    session.Closed();
                    return true;
                }, () => server.Stopping);
            }
            catch (OperationCanceledException)
            {
                // The game is closing; Stop has already put everything back.
            }
        }

        public static void Frame()
        {
            try
            {
                Queue.Pump(RequestsPerFrame);
            }
            catch (Exception e)
            {
                // Session.Handle never throws, but the game must not suffer if it does.
                _log?.LogError("Zazam request failed: " + e.GetType().Name);
            }
            try
            {
                _changes?.Tick();
            }
            catch (Exception e)
            {
                // Tick never throws either; this is only a last guard.
                _log?.LogError("Zazam freeze failed: " + e.GetType().Name);
            }
        }

        public static void Stop()
        {
            // Put the game back first, while this main thread still can.
            try
            {
                _changes?.RestoreAll();
            }
            catch (Exception e)
            {
                _log?.LogError("Zazam could not put values back: " + e.GetType().Name);
            }
            _server?.Dispose();
            _server = null;
        }
    }
}
