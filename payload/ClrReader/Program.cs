using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using Zazam.PayloadCore;

namespace Zazam.ClrReader
{
    /// <summary>
    /// <c>zazam-clr --pid N</c>: opens a .NET game for reading and answers
    /// one JSON request per line on stdin with one JSON reply per line on
    /// stdout. The first line out says whether the game could be opened.
    /// <list type="bullet">
    /// <item><c>{"cmd":"find"}</c>: the values Find values shows, as the Unity plugin sends them.</item>
    /// <item><c>{"cmd":"places","class":"Player","path":"health","scope":"all"}</c>: where a cheat's value is now.</item>
    /// </list>
    /// </summary>
    public static class Program
    {
        public static int Main(string[] args)
        {
            var output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
            var input = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false));
            if (args.Length != 2 || args[0] != "--pid" || !int.TryParse(args[1], NumberStyles.None, CultureInfo.InvariantCulture, out int pid))
            {
                output.WriteLine(ClrGame.ErrorReply("Usage: zazam-clr --pid <process id>"));
                return 2;
            }
            ClrGame game;
            try
            {
                game = ClrGame.Attach(pid);
            }
            catch (Exception e)
            {
                output.WriteLine(ClrGame.ErrorReply("Zazam could not read this game as a .NET game: " + e.Message));
                return 1;
            }
            using (game)
            {
                var hello = new StringBuilder("{\"ok\":true,\"runtime\":");
                JsonWriter.WriteString(hello, game.Version);
                output.WriteLine(hello.Append('}').ToString());
                string? line;
                while ((line = input.ReadLine()) != null)
                {
                    if (line.Trim().Length == 0)
                    {
                        continue;
                    }
                    output.WriteLine(Answer(game, line));
                }
            }
            return 0;
        }

        public static string Answer(ClrGame game, string line)
        {
            try
            {
                if (!(JsonReader.Parse(line) is Dictionary<string, object?> request))
                {
                    return ClrGame.ErrorReply("A request is a JSON object.");
                }
                switch (Text(request, "cmd"))
                {
                    case "find":
                        return Protocol.FoundReply(0, game.Find());
                    case "places":
                        bool isStatic = Text(request, "scope") == "static";
                        return ClrGame.PlacesReply(game.Places(Text(request, "class"), Text(request, "path"), isStatic));
                    default:
                        return ClrGame.ErrorReply("Unknown request.");
                }
            }
            catch (Exception e)
            {
                return ClrGame.ErrorReply(e.Message);
            }
        }

        private static string Text(Dictionary<string, object?> request, string key)
        {
            return request.TryGetValue(key, out object? value) && value is string text
                ? text
                : throw new FormatException("The request has no " + key + ".");
        }
    }
}
