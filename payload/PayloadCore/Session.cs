using System;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// One connection from the app: checks the <c>hello</c>, then answers
    /// requests. Every request line gets exactly one reply line, and nothing
    /// in here may throw, so a bad request can never reach the game.
    /// </summary>
    public sealed class Session
    {
        private readonly Func<string?> _takeExpectedToken;
        private readonly TargetReader _reader;
        private readonly GameChanges _changes;
        private readonly string _payloadVersion;
        private readonly string _unityVersion;
        private bool _authenticated;

        /// <param name="takeExpectedToken">
        /// Returns the token the app handed over for this game, or null if there
        /// is none. Called once, on <c>hello</c>.
        /// </param>
        /// <param name="changes">
        /// Everything Zazam has changed in the game. Shared with the frame loop,
        /// which keeps frozen values written.
        /// </param>
        public Session(Func<string?> takeExpectedToken, TargetReader reader, GameChanges changes, string payloadVersion, string unityVersion)
        {
            _takeExpectedToken = takeExpectedToken;
            _reader = reader;
            _changes = changes;
            _payloadVersion = payloadVersion;
            _unityVersion = unityVersion;
        }

        /// <summary>
        /// The reply to one request line. <paramref name="endSession"/> is set
        /// when the connection must be closed after the reply: after a failed
        /// <c>hello</c>, anything before <c>hello</c>, and <c>unload</c>.
        /// </summary>
        public string Handle(string line, out bool endSession)
        {
            endSession = false;
            Request request;
            try
            {
                request = Protocol.ParseRequest(line);
            }
            catch (ProtocolException e)
            {
                // Before hello, a stranger gets nothing more than one error.
                endSession = !_authenticated;
                return Protocol.ErrorReply(Protocol.TryGetSeq(line) ?? 0, e.Code, e.Message);
            }

            try
            {
                if (!_authenticated)
                {
                    endSession = true;
                    if (request.Command != CommandKind.Hello)
                    {
                        return Protocol.ErrorReply(request.Seq, ErrorCodes.Unauthorized, "The first message must be hello.");
                    }
                    if (request.ProtocolVersion != Protocol.Version)
                    {
                        return Protocol.ErrorReply(request.Seq, ErrorCodes.UnsupportedProtocol,
                            "This payload speaks protocol " + Protocol.Version + ", not " + request.ProtocolVersion + ".");
                    }
                    string? expected = _takeExpectedToken();
                    if (expected == null || request.Token == null || !Protocol.TokensEqual(expected, request.Token))
                    {
                        return Protocol.ErrorReply(request.Seq, ErrorCodes.Unauthorized, "The session token is wrong or missing.");
                    }
                    _authenticated = true;
                    endSession = false;
                    return Protocol.StatusReply(request.Seq, _payloadVersion, _unityVersion);
                }

                switch (request.Command)
                {
                    case CommandKind.Hello:
                        return Protocol.ErrorReply(request.Seq, ErrorCodes.BadRequest, "This session already said hello.");
                    case CommandKind.Status:
                        return Protocol.StatusReply(request.Seq, _payloadVersion, _unityVersion);
                    case CommandKind.Get:
                        ReadResult result = _reader.Read(request.Target!);
                        return Protocol.ValueReply(request.Seq, result.Value, result.Count);
                    case CommandKind.Set:
                        return Protocol.WrittenReply(request.Seq, _changes.Set(request.Target!, request.Value!));
                    case CommandKind.Freeze:
                        return Protocol.WrittenReply(request.Seq, _changes.Freeze(request.Target!, request.Value!, request.KeepEach, request.RefillBelow));
                    case CommandKind.Unfreeze:
                        _changes.Unfreeze(request.Target!);
                        return Protocol.OkReply(request.Seq);
                    case CommandKind.Discover:
                        return Protocol.FoundReply(request.Seq, _reader.NewFinder().Find());
                    case CommandKind.Unload:
                        _changes.RestoreAll();
                        endSession = true;
                        return Protocol.OkReply(request.Seq);
                    default:
                        return Protocol.ErrorReply(request.Seq, ErrorCodes.BadRequest, "Unknown command.");
                }
            }
            catch (ProtocolException e)
            {
                return Protocol.ErrorReply(request.Seq, e.Code, e.Message);
            }
            catch (Exception e)
            {
                // A bug in Zazam, reported instead of crashing the game.
                return Protocol.ErrorReply(request.Seq, ErrorCodes.Internal, "Unexpected " + e.GetType().Name + ": " + e.Message);
            }
        }

        /// <summary>
        /// The connection has ended, however it ended: puts back everything
        /// this session changed, so a crashed app cannot leave values frozen.
        /// Only an app that said hello can have changed anything.
        /// </summary>
        public void Closed()
        {
            if (_authenticated)
            {
                _changes.RestoreAll();
            }
        }
    }
}
