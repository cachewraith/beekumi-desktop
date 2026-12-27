# Homebrew cask for Beekumi. Version and hashes are written by scripts/update-packaging.sh
# from the release's SHA256SUMS.txt; publish by copying this file into a tap
# (e.g. cachewraith/homebrew-tap: Casks/beekumi.rb), then: brew install --cask cachewraith/tap/beekumi
cask "beekumi" do
  arch arm: "arm64", intel: "x64"

  version "2.22.0"
  sha256 arm:   "9b5c4b98e4b8f8c36165b3675dd09e82861fbbe3fd633bc101cfe7695a3c7f1b",
         intel: "045e61a1e1bd0b6c8242733598bc0df371e64850f0eff86067cde913cf63a235"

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
