class Agf < Formula
  desc "Find, search, and resume local AI coding-agent sessions"
  homepage "https://github.com/subinium/agf"
  version "0.19.1"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-apple-darwin.tar.gz"
      sha256 "d07dd30dff744fcd8f718984f6c35ae7cc10afcba31d6b37e1bf14e6370def1a"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-apple-darwin.tar.gz"
      sha256 "7309b88c7b5671325bdce6108aeef9773747ee8fd352edbc527f33e13a9a8c3b"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "7b1b497b31ce238efc4ab16154ab9c061dcd23726452efcbf8c9329d437260ba"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "01a50e637bae10b2fba8afe966e63ca5695cc41ad6ba37e966ec907087fde504"
    end
  end

  def install
    bin.install "agf"
  end

  test do
    assert_match "agf", shell_output("#{bin}/agf --help")
  end
end
