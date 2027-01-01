// swift-tools-version: 5.9
import PackageDescription

let developmentChecks = Context.environment["VELUNE_MAC_BUILD_PURPOSE"] == "development"
let macSwiftSettings: [SwiftSetting] = [.unsafeFlags(["-parse-as-library", "-warnings-as-errors"])]
    + (developmentChecks ? [.define("VELUNE_DEV_CHECKS")] : [])

let package = Package(
    name: "VeluneMac",
    platforms: [.macOS("15.0")],
    dependencies: [
        .package(url: "https://github.com/swiftlang/swift-markdown.git", exact: "0.9.0"),
        .package(url: "https://github.com/open-telemetry/opentelemetry-swift.git", exact: "2.6.0"),
        .package(url: "https://github.com/open-telemetry/opentelemetry-swift-core.git", exact: "2.6.0"),
        .package(url: "https://github.com/grpc/grpc-swift.git", exact: "1.27.6"),
        .package(url: "https://github.com/apple/swift-nio.git", exact: "2.101.3"),
        .package(url: "https://github.com/apple/swift-nio-transport-services.git", exact: "1.28.0")
    ],
    targets: [
        .systemLibrary(name: "VeluneBindingsFFI", path: "build-output/swift-ffi"),
        .target(name: "VeluneBindings", dependencies: ["VeluneBindingsFFI"], path: "build-output/swift-bindings", swiftSettings: [.unsafeFlags(["-warnings-as-errors"])]),
        .target(name: "VeluneWorkspaceModel", path: "app/mac/WorkspaceModel", swiftSettings: [.unsafeFlags(["-warnings-as-errors"])]),
        .executableTarget(name: "velune-workspace-checks", dependencies: ["VeluneWorkspaceModel"], path: "app/mac/WorkspaceModelChecks", swiftSettings: [.unsafeFlags(["-warnings-as-errors"])]),
        .target(
            name: "VeluneTranscriptModel",
            dependencies: ["VeluneBindings"],
            path: "app/mac/TranscriptModel",
            swiftSettings: [.unsafeFlags(["-warnings-as-errors"])]
        ),
        .target(
            name: "VeluneTranscriptRendering",
            dependencies: ["VeluneBindings", .product(name: "Markdown", package: "swift-markdown")],
            path: "app/mac/TranscriptRendering",
            swiftSettings: [.unsafeFlags(["-warnings-as-errors"])]
        ),
        .executableTarget(
            name: "VeluneMac",
            dependencies: [
                "VeluneBindings", "VeluneWorkspaceModel", "VeluneTranscriptModel", "VeluneTranscriptRendering",
                .product(name: "OpenTelemetryProtocolExporter", package: "opentelemetry-swift"),
                .product(name: "OpenTelemetryApi", package: "opentelemetry-swift-core"),
                .product(name: "OpenTelemetrySdk", package: "opentelemetry-swift-core"),
                .product(name: "GRPC", package: "grpc-swift"),
                .product(name: "NIO", package: "swift-nio"),
                .product(name: "NIOTransportServices", package: "swift-nio-transport-services")
            ],
            path: "app/mac",
            exclude: ["Assets", "Licenses", "TranscriptModel", "TranscriptRendering", "WorkspaceModel", "WorkspaceModelChecks"],
            swiftSettings: macSwiftSettings
        )
    ]
)
