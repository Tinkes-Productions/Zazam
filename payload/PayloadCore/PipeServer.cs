using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// The payload's end of the named pipe. Serves one app connection at a
    /// time on a background thread, for as long as the game runs.
    /// </summary>
    /// <remarks>
    /// Made with Win32 calls instead of <c>NamedPipeServerStream</c>, because
    /// Unity's Mono does not reliably support pipe access rules. The pipe:
    /// <list type="bullet">
    /// <item>allows only the current Windows user (no other users, no remote machines),</item>
    /// <item>is created with FILE_FLAG_FIRST_PIPE_INSTANCE and one instance, so
    /// no other program can open a second pipe under the same name,</item>
    /// <item>keeps one handle for its whole life and reconnects on it.</item>
    /// </list>
    /// </remarks>
    public sealed class PipeServer : IDisposable
    {
        /// <param name="line">One request line.</param>
        /// <param name="endSession">Set to close the connection after the reply.</param>
        /// <returns>The reply line, without the newline.</returns>
        public delegate string Handler(string line, out bool endSession);

        private readonly string _path;
        private readonly Func<Handler> _newSession;
        private readonly Action? _connectionEnded;
        private readonly Action<string> _log;
        private readonly IntPtr _pipe;
        private readonly Thread _thread;
        private readonly ManualResetEvent _threadReady = new ManualResetEvent(false);
        private IntPtr _threadHandle;
        private volatile bool _stopping;

        /// <summary>Creates the pipe. Throws <see cref="Win32Exception"/> if it already exists or cannot be made.</summary>
        /// <param name="name">Pipe name without <c>\\.\pipe\</c>, from <see cref="PipeName.For"/>.</param>
        /// <param name="newSession">Called on each new connection; returns that connection's request handler.</param>
        /// <param name="log">Receives short diagnostic lines. Never given request contents.</param>
        /// <param name="connectionEnded">Called on the pipe thread after each connection ends, however it ended.</param>
        public PipeServer(string name, Func<Handler> newSession, Action<string> log, Action? connectionEnded = null)
        {
            _path = @"\\.\pipe\" + name;
            _newSession = newSession;
            _connectionEnded = connectionEnded;
            _log = log;
            _pipe = CreatePipe(_path);
            _thread = new Thread(Serve) { IsBackground = true, Name = "Zazam pipe" };
            _thread.Start();
            _threadReady.WaitOne(2000);
        }

        /// <summary>True while the stopping flag is set; lets queued work give up.</summary>
        public bool Stopping => _stopping;

        public void Dispose()
        {
            if (_stopping)
            {
                return;
            }
            _stopping = true;
            // The pipe thread is blocked in ConnectNamedPipe or ReadFile. Other
            // calls on the same handle would wait behind it, so cancel its I/O
            // instead, repeating in case it was between two calls.
            for (int i = 0; i < 40 && !_thread.Join(50); i++)
            {
                if (_threadHandle != IntPtr.Zero)
                {
                    Native.CancelSynchronousIo(_threadHandle);
                }
            }
            if (_threadHandle != IntPtr.Zero)
            {
                Native.CloseHandle(_threadHandle);
            }
            Native.CloseHandle(_pipe);
            _threadReady.Close();
        }

        private void Serve()
        {
            _threadHandle = Native.OpenThread(Native.THREAD_TERMINATE, false, Native.GetCurrentThreadId());
            _threadReady.Set();
            while (!_stopping)
            {
                try
                {
                    if (!Native.ConnectNamedPipe(_pipe, IntPtr.Zero))
                    {
                        int error = Marshal.GetLastWin32Error();
                        if (error != Native.ERROR_PIPE_CONNECTED)
                        {
                            if (_stopping)
                            {
                                return;
                            }
                            _log("Waiting for the app failed (Windows error " + error + ").");
                            Thread.Sleep(500);
                            continue;
                        }
                    }
                    if (_stopping)
                    {
                        return;
                    }
                    try
                    {
                        ServeConnection(_newSession());
                    }
                    finally
                    {
                        _connectionEnded?.Invoke();
                    }
                }
                catch (Exception e)
                {
                    _log("The connection ended with " + e.GetType().Name + ".");
                }
                finally
                {
                    Native.DisconnectNamedPipe(_pipe);
                }
            }
        }

        private void ServeConnection(Handler handler)
        {
            var stream = new PipeStream(_pipe);
            var reader = new LineReader(stream, Protocol.MaxMessageBytes);
            while (!_stopping)
            {
                string? line;
                try
                {
                    line = reader.ReadLine();
                }
                catch (InvalidDataException e)
                {
                    // The stream is out of step after a bad line, so answer once and hang up.
                    Write(stream, Protocol.ErrorReply(0, ErrorCodes.BadRequest, e.Message));
                    // Wait until the app has read the error: disconnecting
                    // throws away anything it has not read yet.
                    Native.FlushFileBuffers(_pipe);
                    return;
                }
                if (line == null)
                {
                    return; // the app closed the connection
                }
                string reply = handler(line, out bool endSession);
                Write(stream, reply);
                if (endSession)
                {
                    Native.FlushFileBuffers(_pipe);
                    return;
                }
            }
        }

        private static void Write(Stream stream, string reply)
        {
            byte[] bytes = Encoding.UTF8.GetBytes(reply + "\n");
            stream.Write(bytes, 0, bytes.Length);
        }

        /// <summary>Creates the locked-down pipe described in the class remarks.</summary>
        private static IntPtr CreatePipe(string path)
        {
            string sddl = "D:P(A;;GA;;;" + CurrentUserSid() + ")";
            if (!Native.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, out IntPtr descriptor, IntPtr.Zero))
            {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            try
            {
                var attributes = new Native.SECURITY_ATTRIBUTES
                {
                    nLength = Marshal.SizeOf(typeof(Native.SECURITY_ATTRIBUTES)),
                    lpSecurityDescriptor = descriptor,
                    bInheritHandle = 0,
                };
                IntPtr pipe = Native.CreateNamedPipeW(
                    path,
                    Native.PIPE_ACCESS_DUPLEX | Native.FILE_FLAG_FIRST_PIPE_INSTANCE,
                    Native.PIPE_TYPE_BYTE | Native.PIPE_READMODE_BYTE | Native.PIPE_WAIT | Native.PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    Protocol.MaxMessageBytes,
                    Protocol.MaxMessageBytes,
                    0,
                    ref attributes);
                if (pipe == Native.INVALID_HANDLE_VALUE)
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
                return pipe;
            }
            finally
            {
                Native.LocalFree(descriptor);
            }
        }

        /// <summary>The SID of the user running the game, as text (S-1-5-21-...).</summary>
        private static string CurrentUserSid()
        {
            if (!Native.OpenProcessToken(Native.GetCurrentProcess(), Native.TOKEN_QUERY, out IntPtr token))
            {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            IntPtr buffer = IntPtr.Zero;
            try
            {
                Native.GetTokenInformation(token, Native.TokenUser, IntPtr.Zero, 0, out int size);
                buffer = Marshal.AllocHGlobal(size);
                if (!Native.GetTokenInformation(token, Native.TokenUser, buffer, size, out size))
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
                // TOKEN_USER starts with SID_AND_ATTRIBUTES, whose first field is the SID pointer.
                IntPtr sid = Marshal.ReadIntPtr(buffer);
                if (!Native.ConvertSidToStringSidW(sid, out IntPtr text))
                {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
                try
                {
                    return Marshal.PtrToStringUni(text) ?? throw new Win32Exception("The user SID was empty.");
                }
                finally
                {
                    Native.LocalFree(text);
                }
            }
            finally
            {
                if (buffer != IntPtr.Zero)
                {
                    Marshal.FreeHGlobal(buffer);
                }
                Native.CloseHandle(token);
            }
        }

        /// <summary>A Stream over the pipe handle that does not own it.</summary>
        private sealed class PipeStream : Stream
        {
            private readonly IntPtr _handle;

            public PipeStream(IntPtr handle)
            {
                _handle = handle;
            }

            public override int Read(byte[] buffer, int offset, int count)
            {
                if (count == 0)
                {
                    return 0;
                }
                var pinned = GCHandle.Alloc(buffer, GCHandleType.Pinned);
                try
                {
                    IntPtr at = IntPtr.Add(pinned.AddrOfPinnedObject(), offset);
                    if (!Native.ReadFile(_handle, at, count, out int read, IntPtr.Zero))
                    {
                        int error = Marshal.GetLastWin32Error();
                        if (error == Native.ERROR_BROKEN_PIPE || error == Native.ERROR_PIPE_NOT_CONNECTED)
                        {
                            return 0; // the app went away
                        }
                        throw new IOException("Reading the pipe failed (Windows error " + error + ").");
                    }
                    return read;
                }
                finally
                {
                    pinned.Free();
                }
            }

            public override void Write(byte[] buffer, int offset, int count)
            {
                var pinned = GCHandle.Alloc(buffer, GCHandleType.Pinned);
                try
                {
                    while (count > 0)
                    {
                        IntPtr at = IntPtr.Add(pinned.AddrOfPinnedObject(), offset);
                        if (!Native.WriteFile(_handle, at, count, out int written, IntPtr.Zero))
                        {
                            throw new IOException("Writing the pipe failed (Windows error " + Marshal.GetLastWin32Error() + ").");
                        }
                        offset += written;
                        count -= written;
                    }
                }
                finally
                {
                    pinned.Free();
                }
            }

            public override bool CanRead => true;
            public override bool CanSeek => false;
            public override bool CanWrite => true;
            public override long Length => throw new NotSupportedException();
            public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
            public override void Flush() { }
            public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
            public override void SetLength(long value) => throw new NotSupportedException();
        }

        private static class Native
        {
            // CancelSynchronousIo needs THREAD_TERMINATE access.
            public const uint THREAD_TERMINATE = 0x0001;

            [DllImport("kernel32.dll")]
            public static extern uint GetCurrentThreadId();

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern IntPtr OpenThread(uint access, bool inherit, uint threadId);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool CancelSynchronousIo(IntPtr thread);

            public static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);
            public const uint PIPE_ACCESS_DUPLEX = 0x00000003;
            public const uint FILE_FLAG_FIRST_PIPE_INSTANCE = 0x00080000;
            public const uint PIPE_TYPE_BYTE = 0x00000000;
            public const uint PIPE_READMODE_BYTE = 0x00000000;
            public const uint PIPE_WAIT = 0x00000000;
            public const uint PIPE_REJECT_REMOTE_CLIENTS = 0x00000008;
            public const uint TOKEN_QUERY = 0x0008;
            public const int TokenUser = 1;
            public const int ERROR_BROKEN_PIPE = 109;
            public const int ERROR_PIPE_CONNECTED = 535;
            public const int ERROR_PIPE_NOT_CONNECTED = 233;

            [StructLayout(LayoutKind.Sequential)]
            public struct SECURITY_ATTRIBUTES
            {
                public int nLength;
                public IntPtr lpSecurityDescriptor;
                public int bInheritHandle;
            }

            [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
            public static extern IntPtr CreateNamedPipeW(string name, uint openMode, uint pipeMode, uint maxInstances,
                uint outBufferSize, uint inBufferSize, uint defaultTimeout, ref SECURITY_ATTRIBUTES attributes);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool ConnectNamedPipe(IntPtr pipe, IntPtr overlapped);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool DisconnectNamedPipe(IntPtr pipe);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool FlushFileBuffers(IntPtr handle);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool ReadFile(IntPtr handle, IntPtr buffer, int count, out int read, IntPtr overlapped);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool WriteFile(IntPtr handle, IntPtr buffer, int count, out int written, IntPtr overlapped);

            [DllImport("kernel32.dll", SetLastError = true)]
            public static extern bool CloseHandle(IntPtr handle);

            [DllImport("kernel32.dll")]
            public static extern IntPtr GetCurrentProcess();

            [DllImport("kernel32.dll")]
            public static extern IntPtr LocalFree(IntPtr memory);

            [DllImport("advapi32.dll", SetLastError = true)]
            public static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);

            [DllImport("advapi32.dll", SetLastError = true)]
            public static extern bool GetTokenInformation(IntPtr token, int infoClass, IntPtr info, int length, out int returnLength);

            [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
            public static extern bool ConvertSidToStringSidW(IntPtr sid, out IntPtr text);

            [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
            public static extern bool ConvertStringSecurityDescriptorToSecurityDescriptorW(string sddl, uint revision,
                out IntPtr descriptor, IntPtr size);
        }
    }
}
