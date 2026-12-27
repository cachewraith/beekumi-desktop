# Homebrew cask for Beekumi. Version and hashes are written by scripts/update-packaging.sh
# from the release's SHA256SUMS.txt; publish by copying this file into a tap
# (e.g. cachewraith/homebrew-tap: Casks/beekumi.rb), then: brew install --cask cachewraith/tap/beekumi
cask "beekumi" do
  arch arm: "arm64", intel: "x64"

  version "2.21.0"
  sha256 arm:   "6950d84fef5d1e1fa9ba0f0cfdfc87b690f215f2db1a10ec25016afd74ac603c",
         intel: "4d2807f5892c8e9eb750a3a5e20e042c8adb3330b619eba0d7bfc31e30345d7c"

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
