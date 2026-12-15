using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class SessionHistoryFileTests
{
    [Fact]
    public void ReadsTheRustFileNewestFirst()
    {
        const string json = """
            {"version":1,"entries":[
              {"id":1,"peer":"Desk","kind":"saved","startedAt":1700000000,"endedAt":1700000600,"control":false,"filesReceived":0},
              {"id":2,"peer":"Abu's iPhone","kind":"mine","startedAt":1700001000,"control":true,"filesReceived":3}
            ]}
            """;
        var sessions = SessionHistoryFile.Parse(json);
        Assert.Equal(2, sessions.Count);
        Assert.Equal("Abu's iPhone", sessions[0].Peer);
        Assert.True(sessions[0].Control);
        Assert.Null(sessions[0].EndedAt);
        Assert.Equal(3u, sessions[0].FilesReceived);
        Assert.Equal("Desk", sessions[1].Peer);
        Assert.Equal(TimeSpan.FromMinutes(10), sessions[1].EndedAt - sessions[1].StartedAt);
    }

    [Theory]
    [InlineData("")]
    [InlineData("not json")]
    [InlineData("{\"entries\":5}")]
    [InlineData("{\"entries\":[{\"peer\":\"no start\"}, 7]}")]
    public void ABadFileIsAnEmptyList(string json)
    {
        Assert.Empty(SessionHistoryFile.Parse(json));
    }
}
