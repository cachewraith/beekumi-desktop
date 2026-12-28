# Homebrew cask for Beekumi. Version and hashes are written by scripts/update-packaging.sh
# from the release's SHA256SUMS.txt; publish by copying this file into a tap
# (e.g. cachewraith/homebrew-tap: Casks/beekumi.rb), then: brew install --cask cachewraith/tap/beekumi
cask "beekumi" do
  arch arm: "arm64", intel: "x64"

  version "2.23.0"
  sha256 arm:   "bcfbfd3e4939e894ca79472799a2f8dcd445bb43c1a2c3f2156f3ea702d09d08",
         intel: "81e921c180ae60f042c385317837d873f31d5a964147066b0e64c04185a57ddb"

  url "https://github.com/cachewraith/wraithgrid/releases/download/v#{version}/Beekumi-#{version}-mac-#{arch}.dmg"
  name "Beekumi"
  desc "Run many agent CLI sessions side by side, each with its own account"
  homepage "https://github.com/cachewraith/wraithgrid"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :monterey"

  app "Beekumi.app"

  zap trash: [
    "~/Library/Application Support/beekumi",
    "~/Library/Application Support/wraithgrid",
    "~/Library/Logs/Beekumi",
    "~/Library/Preferences/dev.cachewraith.wraithgrid.plist",
  ]

  caveats <<~EOS
    Beekumi is ad-hoc signed and not notarized yet: the first launch asks for confirmation
    in System Settings → Privacy & Security. Accounts live in ~/.beekumi
    (~/.wraithgrid if you had Wraithgrid), which zap leaves alone.
  EOS
end
