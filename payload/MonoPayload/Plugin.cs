using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using BepInEx;
using BepInEx.Logging;
using UnityEngine;
using Zazam.PayloadCore;

namespace Zazam.MonoPayload
{
    /// <summary>
    /// BepInEx entry point. Does nothing in the game until the Zazam app
    /// connects; it only opens the pipe and waits.
    /// </summary>
    [BepInPlugin(Guid, "Zazam", Version)]
    public sealed class Plugin : BaseUnityPlugin
    {
        public const string Guid = "fi.tinkes.zazam";

        /// <summary>Same version as the Rust workspace.</summary>
        public const string Version = "0.1.0";

        private void Awake()
        {
            try
            {
                // Our own hidden object, so a game that cleans up BepInEx's
                // manager object (or changes scene) cannot take Zazam with it.
                var host = new GameObject("Zazam") { hideFlags = HideFlags.HideAndDontSave };
                DontDestroyOnLoad(host);
                host.AddComponent<Runner>().Begin(Logger);
            }
            catch (Exception e)
            {
                Logger.LogError("Zazam could not start: " + e.GetType().Name + ": " + e.Message);
            }
        }
    }

    /// <summary>
    /// Owns the pipe and runs the app's requests on Unity's main thread, a few
    /// per frame.
    /// </summary>
    internal sealed class Runner : MonoBehaviour
    {
        private const int RequestsPerFrame = 8;

        private readonly MainThreadQueue _queue = new MainThreadQueue();
        private ManualLogSource? _log;
        private PipeServer? _server;
        private TargetReader? _reader;
        private GameChanges? _changes;
        // The connection being served. Only the pipe thread uses it.
        private Session? _current;
        private string _unityVersion = "";
        private int _pid;

        public void Begin(ManualLogSource log)
        {
            _log = log;
            _pid = Process.GetCurrentProcess().Id;
            _unityVersion = Application.unityVersion;
            _reader = new TargetReader(new TypeLookup(LoadedAssemblies), new UnityWorld());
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

        private static IReadOnlyList<Assembly> LoadedAssemblies() => AppDomain.CurrentDomain.GetAssemblies();

        /// <summary>
        /// A handler for one app connection. Runs on the pipe thread and hands
        /// each request to the main thread.
        /// </summary>
        private PipeServer.Handler NewSession()
        {
            var session = new Session(() => TokenFile.TakeFromAnyFolder(_pid), _reader!, _changes!, Plugin.Version, _unityVersion);
            _current = session;
            PipeServer server = _server!;
            return (string line, out bool endSession) =>
            {
                var result = _queue.Run(() =>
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
        private void ConnectionEnded()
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
                _queue.Run(() =>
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

        private void Update()
        {
            try
            {
                _queue.Pump(RequestsPerFrame);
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

        private void OnApplicationQuit() => Stop();

        private void OnDestroy() => Stop();

        private void Stop()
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

    /// <summary>Unity's view of the game for <see cref="TargetReader"/>.</summary>
    internal sealed class UnityWorld : IGameWorld
    {
        public IReadOnlyList<object> FindInstances(Type type)
        {
            if (!typeof(UnityEngine.Object).IsAssignableFrom(type))
            {
                throw new ProtocolException(ErrorCodes.WrongType,
                    type.Name + " is not a Unity object, so its instances cannot be listed. Use scope static and a path from a static field.");
            }
            // FindObjectsByType would be the modern call, but it only exists from
            // Unity 2021.3.18 on. FindObjectsOfType works in every Unity 2019+
            // game, so one build of the plugin fits them all.
#pragma warning disable CS0618
            UnityEngine.Object[] all = UnityEngine.Object.FindObjectsOfType(type);
#pragma warning restore CS0618
            var live = new List<UnityEngine.Object>(all.Length);
            foreach (UnityEngine.Object found in all)
            {
                if (found != null)
                {
                    live.Add(found);
                }
            }
            // Older Unity versions do not promise an order; instance ids give a stable one.
            live.Sort((a, b) => a.GetInstanceID().CompareTo(b.GetInstanceID()));
            return live.ConvertAll(o => (object)o);
        }

        /// <summary>Unity overloads == so a destroyed object equals null.</summary>
        public bool IsDestroyed(object obj) => obj is UnityEngine.Object unityObject && unityObject == null;

        public bool CanListInstances(Type type) => typeof(UnityEngine.Object).IsAssignableFrom(type);

        /// <summary>Mono already gives every object its real class.</summary>
        public object AsActualType(object obj) => obj;
    }
}
