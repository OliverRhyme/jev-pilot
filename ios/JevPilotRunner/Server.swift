import Foundation

/// One request, and the way to answer it.
struct Exchange {
    struct Request {
        var method = ""
        var path = ""
        var token: String?
        var body = Data()
    }

    let request: Request
    fileprivate let socket: Int32

    func reply(_ status: Int, _ body: String) {
        let data = Data(body.utf8)
        var out = Data(
            "HTTP/1.1 \(status) -\r\nContent-Length: \(data.count)\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n"
                .utf8)
        out.append(data)
        out.withUnsafeBytes { bytes in
            var sent = 0
            while sent < bytes.count {
                let count = write(socket, bytes.baseAddress! + sent, bytes.count - sent)
                if count <= 0 { break }
                sent += count
            }
        }
        close(socket)
    }
}

/// The smallest HTTP server that will do: loopback only, one request to a
/// connection, handed over in the order they came.
final class Server {
    private let lock = NSLock()
    private var waiting: [Exchange] = []

    init(port: UInt16) throws {
        let listener = socket(AF_INET, SOCK_STREAM, 0)
        var yes: Int32 = 1
        setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = port.bigEndian
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(listener, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, listen(listener, 8) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        Thread.detachNewThread { [weak self] in
            while true {
                let connection = accept(listener, nil, nil)
                if connection < 0 { continue }
                // A caller that has gone must not end the test.
                var on: Int32 = 1
                setsockopt(connection, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
                var limit = timeval(tv_sec: 5, tv_usec: 0)
                setsockopt(connection, SOL_SOCKET, SO_RCVTIMEO, &limit, socklen_t(MemoryLayout<timeval>.size))
                guard let self, let request = Self.read(connection) else {
                    close(connection)
                    continue
                }
                self.lock.lock()
                self.waiting.append(Exchange(request: request, socket: connection))
                self.lock.unlock()
            }
        }
    }

    func next() -> Exchange? {
        lock.lock()
        defer { lock.unlock() }
        return waiting.isEmpty ? nil : waiting.removeFirst()
    }

    private static func read(_ connection: Int32) -> Exchange.Request? {
        var received = Data()
        var buffer = [UInt8](repeating: 0, count: 16_384)
        let blank = Data("\r\n\r\n".utf8)
        while received.count < 1_048_576 {
            if let end = received.range(of: blank) {
                let head = String(decoding: received[..<end.lowerBound], as: UTF8.self)
                    .components(separatedBy: "\r\n")
                let first = head[0].split(separator: " ")
                guard first.count >= 2 else { return nil }
                var request = Exchange.Request()
                request.method = String(first[0])
                request.path = String(first[1])
                var length = 0
                for line in head.dropFirst() {
                    guard let colon = line.firstIndex(of: ":") else { continue }
                    let value = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
                    switch line[..<colon].lowercased() {
                    case "content-length":
                        guard let given = Int(value), (0...1_048_576).contains(given) else {
                            return nil
                        }
                        length = given
                    case "x-jev-token": request.token = value
                    default: break
                    }
                }
                let body = received[end.upperBound...]
                if body.count >= length {
                    request.body = Data(body.prefix(length))
                    return request
                }
            }
            let count = Darwin.read(connection, &buffer, buffer.count)
            if count <= 0 { return nil }
            received.append(contentsOf: buffer[..<count])
        }
        return nil
    }
}
