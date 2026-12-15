namespace Zazam.PayloadCore
{
    /// <summary>
    /// Name of the named pipe the payload opens inside the game.
    /// Must stay in sync with <c>PIPE_PREFIX</c> in the Rust <c>zazam-ipc</c> crate.
    /// </summary>
    public static class PipeName
    {
        public const string Prefix = "zazam-";

        /// <summary>
        /// Pipe name for a game process, without the <c>\\.\pipe\</c> part
        /// (the form <c>NamedPipeServerStream</c> expects).
        /// </summary>
        public static string For(int pid)
        {
            return Prefix + pid.ToString(System.Globalization.CultureInfo.InvariantCulture);
        }
    }
}
