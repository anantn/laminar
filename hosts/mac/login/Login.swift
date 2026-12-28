import AppKit
import Security
import SystemConfiguration
import os

private let log = OSLog(subsystem: "in.kix.laminar.login", category: "login")
func note(_ message: String) {
    os_log("%{public}@", log: log, type: .default, message)
}
@_cdecl("login_note")
func writeNote(_ message: UnsafePointer<CChar>) {
    note(String(cString: message))
}

// Zero is the login window. Never mistake a session in the background for it.
@_cdecl("login_console")
func console() -> Int64 {
    autoreleasepool {
        guard !login_stopping(), let session = CGSessionCopyCurrentDictionary() as? [String: Any],
              session["kCGSSessionOnConsoleKey"] as? Bool == true else { return -1 }
        var uid: uid_t = 0
        let name = SCDynamicStoreCopyConsoleUser(nil, &uid, nil) as String?
        if name == nil || name == "loginwindow" {
            return session["kCGSessionLoginDoneKey"] as? Bool == false ? 0 : -1
        }
        // A signed-in root also has uid zero.
        return uid == 0 ? -1 : Int64(uid)
    }
}

// Who is signed in on the screen, or -1. The administrator's question starts the
// helper outside every session, where CGSession has no answer.
@_cdecl("login_person")
func person() -> Int64 {
    autoreleasepool {
        var uid: uid_t = 0
        let name = SCDynamicStoreCopyConsoleUser(nil, &uid, nil) as String?
        return name == nil || name == "loginwindow" || uid == 0 ? -1 : Int64(uid)
    }
}

@_cdecl("login_session")
func loginSession() -> UInt32 {
    var id: SecuritySessionId = 0
    guard SessionGetInfo(callerSecuritySession, &id, nil) == errSecSuccess else { return 0 }
    return id
}

@_cdecl("login_version")
func version(_ path: UnsafePointer<CChar>, _ verify: Bool) -> Int32 {
    let url = URL(fileURLWithPath: String(cString: path))
    if verify {
        var me: SecCode?, origin: SecStaticCode?, requirement: SecRequirement?, copy: SecStaticCode?
        guard SecCodeCopySelf([], &me) == errSecSuccess, let me,
              SecCodeCopyStaticCode(me, [], &origin) == errSecSuccess, let origin,
              SecCodeCopyDesignatedRequirement(origin, [], &requirement) == errSecSuccess, let requirement,
              SecCodeCheckValidity(me, [], requirement) == errSecSuccess,
              SecStaticCodeCreateWithPath(url as CFURL, [], &copy) == errSecSuccess, let copy else { return 0 }
        let flags = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSCheckNestedCode | kSecCSCheckAllArchitectures)
        var error: Unmanaged<CFError>?
        let status = SecStaticCodeCheckValidityWithErrors(copy, flags, requirement, &error)
        error?.release()
        guard status == errSecSuccess else { return 0 }
    }
    // The host has the same identifier. Only this helper has these entries.
    guard let data = try? Data(contentsOf: url.appendingPathComponent("Contents/Info.plist")),
          let info = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
          info["CFBundleExecutable"] as? String == "laminar-login",
          let value = info["LaminarLoginVersion"] as? String else { return 0 }
    return Int32(value) ?? 0
}

func symbol<T>(_ name: String) -> T? {
    guard let address = dlsym(UnsafeMutableRawPointer(bitPattern: -2), name) else { return nil }
    return unsafeBitCast(address, to: T.self)
}

// As for the microphone, paths and arguments never become AppleScript source.
private func authorize(_ args: [String]) throws -> Int32 {
    guard let exe = Bundle.main.executableURL else { throw CocoaError(.fileNoSuchFile) }
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    task.arguments = ["-e", """
        on run argv
            set cmd to quoted form of item 1 of argv
            repeat with arg in rest of argv
                set cmd to cmd & " " & quoted form of (contents of arg)
            end repeat
            try
                return do shell script cmd with prompt "Laminar wants to change remote sign-in on this Mac." with administrator privileges
            on error number -128
                return "cancelled"
            end try
        end run
        """, exe.path] + args
    let output = Pipe()
    task.standardOutput = output
    try task.run()
    let bytes = output.fileHandleForReading.readDataToEndOfFile()
    task.waitUntilExit()
    guard task.terminationStatus == 0 else { return 1 }
    if String(decoding: bytes, as: UTF8.self).trimmingCharacters(in: .newlines) == "cancelled" { return 2 }
    if args == ["allow", "list"] {
        for line in String(decoding: bytes, as: UTF8.self).split(whereSeparator: { $0.isNewline }) { print(line) }
    }
    return 0
}

@main
struct Login {
    static func main() {
        let args = Array(CommandLine.arguments.dropFirst())
        if geteuid() != 0, args.first == "allow", args.count >= 2 {
            let setup = args.count == 2 && ["install", "on", "off", "list", "remove"].contains(args[1])
            let drop = args.count == 3 && args[1] == "drop" && UInt32(args[2]) != nil
            if setup || drop {
                do { exit(try authorize(args)) }
                catch { fputs("Couldn't ask for an administrator\n", stderr); exit(1) }
            }
        }
        guard args == ["hand"] else { exit(login_run()) }
        guard geteuid() == 0 else { fputs("An administrator is needed\n", stderr); exit(1) }
        signal(SIGPIPE, SIG_IGN)
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        DispatchQueue.global(qos: .userInitiated).async {
            exit(login_run())
        }
        app.run()
    }
}
