# Homebrew cask template for pescrv/homebrew-tap
# Place at: Casks/cq-studio.rb
# Replace __VERSION__ and __SHA256_*__ placeholders when CQ Studio macOS DMGs ship.
cask "cq-studio" do
  arch arm: "aarch64", intel: "x86_64"

  version "__VERSION__"
  sha256 arm:   "__SHA256_DMG_ARM64__",
         intel: "__SHA256_DMG_X86_64__"

  url "https://github.com/pescrv/cq/releases/download/v#{version}/CQ.Studio_#{version}_#{arch}.dmg",
      verified: "github.com/pescrv/cq/"
  name "CQ Studio"
  desc "Cross-platform SDR workstation powered by CQ Sentinel"
  homepage "https://cqradio.app"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :ventura"

  app "CQ Studio.app"

  zap trash: [
    "~/Library/Application Support/dev.cqradio.studio",
    "~/Library/Caches/dev.cqradio.studio",
    "~/Library/Preferences/dev.cqradio.studio.plist",
    "~/Library/Saved Application State/dev.cqradio.studio.savedState",
  ]
end
