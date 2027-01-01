import Foundation

enum StreamEvent: Sendable {
    /// Media path is up.
    case connected
    /// Nothing arrives from the shed at the moment (true), or it is back (false).
    case quiet(Bool)
    /// The `input` data channel is open.
    case inputReady
    /// The session is over; the string is the receive core's reason.
    case disconnected(String)
    /// Text was copied on the shed (`{"t":"clipboard","len":N}`); only its length, never the text.
    case clipboard(length: Int)
    /// Text was copied on the shed, but it's too long to fetch.
    case clipboardTooLong
    /// Which field has focus on the shed, and on which site (`{"t":"focus",...}`).
    case focus(ShedFocus)
    /// Something about the human's input the shed wants them to know (a refused fill).
    case notice(String)
    /// A login was typed; `password` false: its password field comes on the next page.
    case filled(password: Bool)
    /// A browser on the shed wants a passkey, or no longer does.
    case passkey(PasskeyQuestion)
    /// The shed ended the session on purpose (`{"t":"ended","reason":…}`): `replaced` when another
    /// device opened one, `closed` when the request was closed. Never reconnected on its own.
    case ended(reason: String)
}

/// The browser window and HTTPS host verified by the Mac.
struct AutofillTarget: Codable, Equatable, Sendable {
    let site: String
    let window: UInt32
}

/// The field with keyboard focus on the shed. Drives the password button: a password field on a
/// known site gets "Password for account.mirakl.net", and a password is only typed into one.
struct ShedFocus: Equatable, Sendable {
    enum Field: String, Sendable {
        case password, text
    }

    var field: Field?
    /// Host of the web page (`account.mirakl.net`); nil outside a browser.
    var site: String?
    /// The text field asks for a one-time code.
    var code = false
    /// The middle of the field, as fractions of the window.
    var place: CGPoint?
    var loginTarget: AutofillTarget?
    var onePassword: AutofillTarget?
    /// A browser that doesn't show the shed its fields: no tap can make `field` appear.
    var unreadable = false
}

/// A message from the shed on the `input` channel (docs/protocol.md).
private struct ShedMessage: Decodable {
    let t: String
    let len: Int?
    let tooLong: Bool?
    let field: String?
    let site: String?
    let code: Bool?
    let at: [Double]?
    let loginTarget: AutofillTarget?
    let onePassword: AutofillTarget?
    let unreadable: Bool?
    let text: String?
    let password: Bool?
    let reason: String?
    let id: Int?
    let op: String?
    let hash: Data?
    let credentials: [Data]?
    let user: PasskeyQuestion.User?
}

struct StreamSetupError: LocalizedError {
    let detail: String
    var errorDescription: String? { "Couldn't set up the connection." }
}

/// Owns one `SbClient` from the Rust receive core (WebRTC, depacketization, `input` channel).
///
/// The core calls back on its receive thread: frames are decoded there and pushed into the
/// `PlayoutBuffer`; state changes go to `onEvent`. `close()` frees the client off the main thread
/// and never from inside a callback.
final class StreamConnection: @unchecked Sendable {
    private let lock = NSLock()
    private var client: OpaquePointer?
    private var context: Unmanaged<StreamSink>?

    private init(client: OpaquePointer, context: Unmanaged<StreamSink>) {
        self.client = client
        self.context = context
    }

    deinit {
        Self.free(client, context)
    }

    /// Creates the client and its SDP offer. Blocks while resolving `host`; call off the main thread.
    static func open(
        host: String, playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void
    ) throws -> (connection: StreamConnection, offer: String) {
        let sink = StreamSink(playout: playout, onEvent: onEvent)
        // The core holds this pointer until `sb_client_free` returns; the retain keeps it valid.
        let context = Unmanaged.passRetained(sink)
        var offerPointer: UnsafeMutablePointer<CChar>?
        guard let client = sb_client_new(host, context.toOpaque(), onFrameCallback, onStateCallback, &offerPointer) else {
            // On failure the core reported the reason synchronously and kept no reference.
            context.release()
            throw StreamSetupError(detail: sink.lastDetail ?? "unknown error")
        }
        let connection = StreamConnection(client: client, context: context)
        guard let offerPointer else {
            connection.close()
            throw StreamSetupError(detail: "no offer")
        }
        let offer = String(cString: offerPointer)
        sb_string_free(offerPointer)
        return (connection, offer)
    }

    /// Asks the shed for the session with a single packet. `answer` tells what came of it; without one the
    /// session is over, and the reason went to `onEvent`. Blocks while resolving `host`; call off the main thread.
    static func express(
        host: String, request: String, playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void
    ) throws -> (connection: StreamConnection, answer: AsyncStream<ExpressAnswer>) {
        let (answer, answers) = AsyncStream.makeStream(of: ExpressAnswer.self)
        let sink = StreamSink(playout: playout, onEvent: onEvent, answers: answers)
        let context = Unmanaged.passRetained(sink)
        let port = UInt16(clamping: ShedAddress.port)
        guard let client = sb_client_express(host, port, request, context.toOpaque(), onFrameCallback, onStateCallback) else {
            context.release()
            throw StreamSetupError(detail: sink.lastDetail ?? "unknown error")
        }
        return (StreamConnection(client: client, context: context), answer)
    }

    /// Applies the shed's SDP answer and starts receiving. On failure the reason arrives via `onEvent`.
    @discardableResult
    func start(answer: String) -> Bool {
        lock.withLock {
            guard let client else { return false }
            return answer.withCString { sb_client_start(client, $0) }
        }
    }

    /// Queues one input message (JSON, docs/protocol.md). Cheap; safe to call per touch event.
    func send(_ json: String) {
        lock.withLock {
            guard let client else { return }
            _ = json.withCString { sb_client_send_input(client, $0) }
        }
    }

    func close() {
        let (client, context) = lock.withLock {
            let taken = (self.client, self.context)
            self.client = nil
            self.context = nil
            return taken
        }
        Self.free(client, context)
    }

    private static func free(_ client: OpaquePointer?, _ context: Unmanaged<StreamSink>?) {
        guard let client else {
            context?.release()
            return
        }
        // `sb_client_free` joins the receive thread, so keep it off the main thread. The sink must
        // stay alive until it returns: the thread may still be inside a callback.
        DispatchQueue.global(qos: .utility).async {
            sb_client_free(client)
            context?.release()
        }
    }
}

/// Callback context. Lives on the receive thread except for construction.
private final class StreamSink {
    private let decoder = H264Decoder()
    private let playout: PlayoutBuffer
    private let onEvent: @Sendable (StreamEvent) -> Void
    /// Last disconnect reason; read after a synchronous setup failure.
    private(set) var lastDetail: String?
    private let answers: AsyncStream<ExpressAnswer>.Continuation?

    init(
        playout: PlayoutBuffer, onEvent: @escaping @Sendable (StreamEvent) -> Void,
        answers: AsyncStream<ExpressAnswer>.Continuation? = nil
    ) {
        self.playout = playout
        self.onEvent = onEvent
        self.answers = answers
    }

    func receiveFrame(_ data: UnsafeBufferPointer<UInt8>, keyframe: Bool, rtpMs: Double, receivedMs: Double) {
        guard let pixelBuffer = decoder.decode(data) else { return }
        playout.push(DecodedFrame(
            pixelBuffer: pixelBuffer, rtpMs: rtpMs, receivedMs: receivedMs, keyframe: keyframe,
            decodedMs: WallClock.nowMs(), bytes: data.count))
    }

    func receiveState(_ state: Int32, detail: String) {
        switch state {
        case SB_STATE_CONNECTED: onEvent(.connected)
        case SB_STATE_INPUT_READY: onEvent(.inputReady)
        case SB_STATE_QUIET: onEvent(.quiet(true))
        case SB_STATE_HEARD: onEvent(.quiet(false))
        case SB_STATE_DISCONNECTED:
            lastDetail = detail
            onEvent(.disconnected(detail))
            answers?.finish()
        case SB_STATE_ANSWERED:
            if let answer = try? JSONDecoder().decode(ExpressAnswer.self, from: Data(detail.utf8)) { answers?.yield(answer) }
            answers?.finish()
        case SB_STATE_MESSAGE:
            // Rare (copying, focus moving to another field); never carries typed or copied content.
            guard let message = try? JSONDecoder().decode(ShedMessage.self, from: Data(detail.utf8)) else { return }
            switch message.t {
            case "clipboard":
                if message.tooLong == true {
                    onEvent(.clipboardTooLong)
                } else if let length = message.len, length > 0 {
                    onEvent(.clipboard(length: length))
                }
            case "focus":
                onEvent(.focus(ShedFocus(
                    field: message.field.flatMap(ShedFocus.Field.init), site: message.site,
                    code: message.code ?? false,
                    place: message.at.flatMap { $0.count == 2 ? CGPoint(x: $0[0] / 1000, y: $0[1] / 1000) : nil },
                    loginTarget: message.loginTarget, onePassword: message.onePassword,
                    unreadable: message.unreadable ?? false)))
            case "notice":
                if let text = message.text { onEvent(.notice(text)) }
            case "filled":
                onEvent(.filled(password: message.password ?? false))
            case "passkey":
                guard let id = message.id, let kind = message.op.flatMap(PasskeyQuestion.Kind.init) else { return }
                onEvent(.passkey(PasskeyQuestion(
                    id: id, kind: kind, site: message.site ?? "", hash: message.hash ?? Data(),
                    credentials: message.credentials ?? [], user: message.user)))
            case "ended":
                onEvent(.ended(reason: message.reason ?? "closed"))
            default: break
            }
        default: break
        }
    }
}

private let onFrameCallback: SbFrameCallback = { context, data, length, keyframe, rtpMs, receivedMs in
    guard let context, let data, length > 0 else { return }
    Unmanaged<StreamSink>.fromOpaque(context).takeUnretainedValue().receiveFrame(
        UnsafeBufferPointer(start: data, count: length), keyframe: keyframe, rtpMs: rtpMs, receivedMs: receivedMs)
}

private let onStateCallback: SbStateCallback = { context, state, detail in
    guard let context else { return }
    let text = detail.map { String(cString: $0) } ?? ""
    Unmanaged<StreamSink>.fromOpaque(context).takeUnretainedValue().receiveState(state, detail: text)
}
