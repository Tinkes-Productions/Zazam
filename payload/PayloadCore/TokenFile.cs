using System;
using System.Globalization;
using System.IO;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// The session token the app hands over. Before connecting, the app writes
    /// a fresh token to <c>%LOCALAPPDATA%\Zazam\sessions\&lt;pid&gt;.token</c>,
    /// a folder only the current user can read. The payload takes it on
    /// <c>hello</c> and deletes it, so each token works once.
    /// Must stay in sync with <c>token_file_path</c> in the Rust zazam-ipc crate.
    /// </summary>
    public static class TokenFile
    {
        /// <summary>A token file is never larger than this; anything bigger is ignored.</summary>
        public const int MaxBytes = 128;

        /// <summary><c>%LOCALAPPDATA%\Zazam\sessions</c>.</summary>
        public static string DefaultDirectory() =>
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Zazam", "sessions");

        public static string PathFor(string directory, int pid) =>
            Path.Combine(directory, pid.ToString(CultureInfo.InvariantCulture) + ".token");

        /// <summary>
        /// Takes the token from <see cref="DefaultDirectory"/>, or, when it is
        /// not there, from a packaged app's private copy of that folder. When a
        /// packaged app (for example one installed as MSIX) starts Zazam,
        /// Windows quietly writes Zazam's new files under
        /// <c>%LOCALAPPDATA%\Packages\&lt;package&gt;\LocalCache\Local</c>
        /// instead, and the game, which is not packaged, would never see them.
        /// Those folders belong to the same user, like the default one.
        /// </summary>
        public static string? TakeFromAnyFolder(int pid) =>
            Take(DefaultDirectory(), pid) ?? TakeFromPackages(PackagesDirectory(), pid);

        /// <summary><c>%LOCALAPPDATA%\Packages</c>.</summary>
        public static string PackagesDirectory() =>
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Packages");

        /// <summary>
        /// Looks for the token in each package's redirected
        /// <c>LocalCache\Local\Zazam\sessions</c> folder under
        /// <paramref name="packages"/>. Never throws.
        /// </summary>
        public static string? TakeFromPackages(string packages, int pid)
        {
            string[] folders;
            try
            {
                folders = Directory.GetDirectories(packages);
            }
            catch (Exception)
            {
                return null;
            }
            foreach (string folder in folders)
            {
                string directory = Path.Combine(folder, "LocalCache", "Local", "Zazam", "sessions");
                string? token = Take(directory, pid);
                if (token != null)
                {
                    return token;
                }
            }
            return null;
        }

        /// <summary>
        /// Reads and deletes the token for <paramref name="pid"/>. Returns null
        /// when there is no valid token. Never throws.
        /// </summary>
        public static string? Take(string directory, int pid)
        {
            string path = PathFor(directory, pid);
            try
            {
                var info = new FileInfo(path);
                if (!info.Exists)
                {
                    return null;
                }
                string? token = null;
                if (info.Length <= MaxBytes)
                {
                    token = File.ReadAllText(path, Encoding.ASCII).Trim();
                }
                File.Delete(path);
                return token != null && Protocol.IsValidToken(token) ? token : null;
            }
            catch (Exception)
            {
                return null;
            }
        }
    }
}
