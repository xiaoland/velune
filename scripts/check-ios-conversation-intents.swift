@main
struct CheckConversationIntents {
    @MainActor
    static func main() async {
        let queue = ConversationIntentQueue()
        let (started, notifyStarted) = AsyncStream<Void>.makeStream()
        let (release, releaseFirst) = AsyncStream<Void>.makeStream()
        var observed = [String]()
        queue.submit {
            observed.append("send started")
            notifyStarted.yield()
            for await _ in release { break }
            observed.append("send delivered")
        }
        for await _ in started { break }
        let refresh = queue.submit { observed.append("refresh delivered") }
        let edit = queue.submit { observed.append("edit delivered") }
        releaseFirst.yield()
        await refresh.value
        await edit.value
        precondition(observed == ["send started", "send delivered", "refresh delivered", "edit delivered"])
    }
}
