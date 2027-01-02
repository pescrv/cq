# Homebrew formula template for pescrv/homebrew-tap
# Place at: Formula/cq-sentinel.rb
# Replace __VERSION__ and __SHA256_*__ placeholders during release publishing.
class CqSentinel < Formula
  desc "Single-binary Rust SDR CLI, MCP server, autonomous watch daemon, and CQ Studio backend"
  homepage "https://cqradio.app"
  version "__VERSION__"
  license "AGPL-3.0-or-later"

  # `serve` fetches satellite elements with it.
  uses_from_macos "curl"

  on_macos do
    on_arm do
      url "https://github.com/pescrv/cq/releases/download/v#{version}/cq-sentinel-#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "__SHA256_DARWIN_ARM64__"
    end

    on_intel do
      url "https://github.com/pescrv/cq/releases/download/v#{version}/cq-sentinel-#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "__SHA256_DARWIN_X86_64__"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/pescrv/cq/releases/download/v#{version}/cq-sentinel-#{version}-aarch64-unknown-linux-musl.tar.gz"
      sha256 "__SHA256_LINUX_ARM64__"
    end

    on_intel do
      url "https://github.com/pescrv/cq/releases/download/v#{version}/cq-sentinel-#{version}-x86_64-unknown-linux-musl.tar.gz"
      sha256 "__SHA256_LINUX_X86_64__"
    end
  end

  def install
    bin.install "cq-sentinel"
  end

  test do
    output = shell_output("#{bin}/cq-sentinel doctor --json")
    assert_match "{", output
  end
end
