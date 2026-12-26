class Agf < Formula
  desc "Find, search, and resume local AI coding-agent sessions"
  homepage "https://github.com/subinium/agf"
  version "0.19.0"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-apple-darwin.tar.gz"
      sha256 "135a9228d75b77b10c57440e2739c4cf0eee56561e4f3acfa827836051729821"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-apple-darwin.tar.gz"
      sha256 "a7f9d0bf214ee918c8e448d8ae9370874ffc06080b18c8cc55890a193191332e"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "20919ddeab1edfaedaad9a7747afbc17cf3105c1de86e43f71407dd67f5d6a6a"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "4767bbef2bbc1abe03e0b1b2351b3a963475327bd02b095083e7abc4a4daecf2"
    end
  end

  def install
    bin.install "agf"
  end

  test do
    assert_match "agf", shell_output("#{bin}/agf --help")
  end
end
