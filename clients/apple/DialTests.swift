// A connect that got no answer must not end the one that came after it, which End session and
// Connect start while it still waits. clients/apple/dial-test.sh builds and runs it, without a window.
#if DIAL_TEST
import Foundation

nonisolated(unsafe) private var calls = 0
@main struct DialTrial {
  @MainActor static func main() async {
    setvbuf(stdout, nil, _IONBF, 0)
    // A computer that takes a call, says nothing, and hangs up on the first one after 3 s.
    let s = socket(AF_INET, SOCK_STREAM, 0)
    var at = sockaddr_in(); at.sin_family = sa_family_t(AF_INET); at.sin_addr.s_addr = inet_addr("127.0.0.1")
    var size = socklen_t(MemoryLayout<sockaddr_in>.size)
    withUnsafeMutablePointer(to: &at) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
      precondition(bind(s, $0, size) == 0 && listen(s, 8) == 0 && getsockname(s, $0, &size) == 0)
    } }
    Thread.detachNewThread {
      let first = accept(s, nil, nil); sleep(3); close(first); print("         the first call is hung up")
      while accept(s, nil, nil) >= 0 { print("         a later call is taken"); calls += 1 }
    }
    let link = Link(), began = Date()
    func say(_ what: String) { print(String(format: "%5.1f s  %@: wanted %d, status \"%@\"", Date().timeIntervalSince(began), what, link.desired ? 1 : 0, link.status)) }
    link.address = "127.0.0.1:\(UInt16(bigEndian: at.sin_port))"
    link.code = newCode
    link.connect()
    try? await Task.sleep(for: .seconds(1)); say("the first dial waits"); let waited = link.desired
    let shown = link.shownCode
    link.suspend()
    link.resume(wasShowing: false)
    precondition(shown != nil && link.shownCode == shown && link.connects == 1)
    link.disconnect()
    precondition(link.shownCode == nil && !link.desired)
    link.code = "12345678"
    link.connect(); say("ended, and connected again")
    while Date().timeIntervalSince(began) < 9 { try? await Task.sleep(for: .milliseconds(100)) }
    say("the second one still waits for its answer")
    let fine = waited && calls > 0 && link.desired && link.status != Link.unreached
    print(fine ? "ALL PASSED" : calls == 0 ? "FAILED: no second call" : "FAILED: the first one's end was taken for the second's"); exit(fine ? 0 : 1)
  }
}
#endif
