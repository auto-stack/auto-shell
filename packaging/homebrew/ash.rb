# Homebrew formula template for AutoShell (ash)
# Aligned with .github/workflows/release.yml artifacts and SHA256SUMS.txt.
#
# Replace <VERSION> and <SHA256_*> with values from the GitHub Release's
# SHA256SUMS.txt when publishing a new tag.

class Ash < Formula
  desc "Structured, AI-ready daily-driver shell powered by AutoLang"
  homepage "https://github.com/auto-stack/auto-shell"
  version "<VERSION>"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/auto-stack/auto-shell/releases/download/v#{version}/ash-macos-arm64.tar.gz"
      sha256 "<SHA256_MACOS_ARM64>"
    end
    on_intel do
      url "https://github.com/auto-stack/auto-shell/releases/download/v#{version}/ash-macos-x86_64.tar.gz"
      sha256 "<SHA256_MACOS_X86_64>"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/auto-stack/auto-shell/releases/download/v#{version}/ash-linux-arm64.tar.gz"
      sha256 "<SHA256_LINUX_ARM64>"
    end
    on_intel do
      url "https://github.com/auto-stack/auto-shell/releases/download/v#{version}/ash-linux-x86_64.tar.gz"
      sha256 "<SHA256_LINUX_X86_64>"
    end
  end

  def install
    bin.install "ash"
    pkgshare.install "skills" if Dir.exist?("skills")
  end

  test do
    assert_match "ash", shell_output("#{bin}/ash --version").downcase
  end
end
