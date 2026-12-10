import CoreGraphics
import Foundation

guard CommandLine.arguments.count == 2,
      let pid = Int32(CommandLine.arguments[1]), pid > 1,
      CGPreflightPostEventAccess()
else {
    FileHandle.standardError.write(Data("Cannot post a key event to the isolated Zed process\n".utf8))
    exit(1)
}

for down in [true, false] {
    let event = CGEvent(keyboardEventSource: nil, virtualKey: 111, keyDown: down)
    event?.postToPid(pid)
}
