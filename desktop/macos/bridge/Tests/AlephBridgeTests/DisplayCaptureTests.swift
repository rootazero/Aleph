import XCTest
@testable import AlephBridge

/// The `screen.capture` display rail: naming a display, and refusing to
/// capture a different one than the caller asked for.
final class DisplayCaptureTests: XCTestCase {
    private final class SyntheticDisplay {
        let displayID: CGDirectDisplayID

        init(displayID: CGDirectDisplayID) {
            self.displayID = displayID
        }
    }

    private func decode(_ json: String) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: Data(json.utf8))
    }

    func testDisplayIdDecoderAcceptsIntegralUInt32() throws {
        XCTAssertEqual(try decodeDisplayId(.number(42)), Optional<UInt32>(42))
        XCTAssertEqual(try decodeDisplayId(.number(0)), Optional<UInt32>(0))
        XCTAssertEqual(
            try decodeDisplayId(.number(4294967295)), Optional<UInt32>(UInt32.max)
        )
    }

    func testDisplayIdDecoderRejectsNonIntegralOrOutOfRange() throws {
        // Each of these used to be converted with `UInt32(_:)`, which traps on
        // a fractional or out-of-range double — a crash instead of an error.
        for raw in [42.5, -1, 4294967296] as [Double] {
            XCTAssertThrowsError(try decodeDisplayId(.number(raw)), "\(raw)") { error in
                XCTAssertEqual((error as? RpcError)?.code, -32602, "\(raw)")
            }
        }
        // A string is not a display name either.
        XCTAssertThrowsError(try decodeDisplayId(.string("42"))) { error in
            XCTAssertEqual((error as? RpcError)?.code, -32602)
        }
    }

    func testAbsentOrNullDisplayIdMeansTheWholeScreen() throws {
        XCTAssertNil(try decodeDisplayId(nil))
        XCTAssertNil(try decodeDisplayId(.null))
    }

    func testSelectDisplayByIdReturnsTheNamedDisplay() throws {
        let displays = [SyntheticDisplay(displayID: 7), SyntheticDisplay(displayID: 42)]
        let picked = try selectDisplayById(displays, displayID: { $0.displayID }, requested: 42)
        XCTAssertEqual(picked.displayID, 42)
    }

    func testSelectDisplayByIdFailsForAnUnknownDisplay() throws {
        let displays = [SyntheticDisplay(displayID: 7)]
        XCTAssertThrowsError(
            try selectDisplayById(displays, displayID: { $0.displayID }, requested: 42)
        ) { error in
            let rpcError = error as? RpcError
            XCTAssertEqual(rpcError?.code, -32004)
            XCTAssertTrue(
                rpcError?.message.contains("42") ?? false,
                rpcError?.message ?? "no message"
            )
        }
    }

    func testSelectDisplayByIdUsesThePrimaryOnlyWhenNoDisplayWasNamed() throws {
        let primaryID = CGMainDisplayID()
        let displays = [SyntheticDisplay(displayID: 7), SyntheticDisplay(displayID: primaryID)]
        let picked = try selectDisplayById(displays, displayID: { $0.displayID }, requested: nil)
        XCTAssertEqual(picked.displayID, primaryID)

        // Without a primary among the displays, the first one is used.
        let withoutPrimary = [SyntheticDisplay(displayID: 7)]
        let fallback = try selectDisplayById(
            withoutPrimary, displayID: { $0.displayID }, requested: nil
        )
        XCTAssertEqual(fallback.displayID, 7)
    }

    func testCaptureParamsPreserveRegionCoordinates() throws {
        let params = try decode(
            #"{"display_id":42,"region":{"x":12.5,"y":34,"width":56,"height":78}}"#
        )
        let request = try decodeCaptureParams(params)
        XCTAssertEqual(request.displayId, Optional<UInt32>(42))
        let region = try XCTUnwrap(request.region)
        XCTAssertEqual(region.x, 12.5)
        XCTAssertEqual(region.y, 34)
        XCTAssertEqual(region.width, 56)
        XCTAssertEqual(region.height, 78)
    }

    func testCaptureParamsRejectAnUnusableDisplayId() throws {
        for json in [#"{"display_id":42.5}"#, #"{"display_id":-1}"#, #"{"display_id":4294967296}"#] {
            let params = try decode(json)
            XCTAssertThrowsError(try decodeCaptureParams(params), json) { error in
                XCTAssertEqual((error as? RpcError)?.code, -32602, json)
            }
        }
    }
}
