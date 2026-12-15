using Zazam.PayloadCore;

namespace Zazam.PayloadCore.Tests;

public class PipeNameTests
{
    [Fact]
    public void MatchesRustIpcFormat()
    {
        // Same expected value as pipe_name_matches_payload_format in crates/ipc.
        Assert.Equal("zazam-1234", PipeName.For(1234));
    }
}
