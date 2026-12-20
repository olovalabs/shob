// Approved split release from https://opencode.ai/update/api/latest/browser-engine/opencode.
// Update the protocol check and both artifact pins together when upgrading CEF.
pub(super) const VERSION: &str = "158.0.7-71";
pub(super) const MAJOR: u64 = 158;

pub(super) struct Artifact<'a> {
    pub url: &'a str,
    pub sha: &'static str,
    pub size: u64,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-linux-x64.tar.zst",
        sha: "ee19d19d4f5c6d23def5fd7f10172f4717e8cbbd84196ebdc5eaba1ddf1af5b1",
        size: 137_015_833,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-linux-x64.tar.zst",
        sha: "d73f93f74dfbd2cd3c46975eb06091d4580b5ef5410a0695c491d7d8c0df6122",
        size: 1_930_237,
    },
];

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-linux-arm64.tar.zst",
        sha: "4e4bdf2fa19e9fc36b9569e9fcd842326b2c6ddf50854e177fd97357423fc9ea",
        size: 132_534_741,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-linux-arm64.tar.zst",
        sha: "6f7e6b49e66beec02748054016dd1b6c865ead2aa8739d4e5d5712ba4a962bec",
        size: 1_701_414,
    },
];

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-macos-x64.zip",
        sha: "75bce8ed9826a7f3595c77a1f04063dbd9c02ba9aa0504507bd07155d42547c0",
        size: 152_843_834,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-macos-x64.zip",
        sha: "93c9a8ea03acf00e83806063bae48f80ae2d78bbe70503ff42975c2cfb28159e",
        size: 3_425_379,
    },
];

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-macos-arm64.zip",
        sha: "dab5bda58479467bc283ced6304bda8c4a1b25e1fc652dc25be252fa627f281f",
        size: 133_870_101,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-macos-arm64.zip",
        sha: "8754d821764b58e5ea647731ada236b9d83c1482c06a7dde73442051bde87c0c",
        size: 3_199_226,
    },
];

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-windows-x64.tar.zst",
        sha: "4b89d5d59db84afd2869f3d4f7d6cb8159efe5d492bfa2af1391a0e2c364b174",
        size: 146_721_905,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-windows-x64.tar.zst",
        sha: "c2ce6a92efc1b1659b56cfdc50cf4f3b1c00238a40246f86409c3ddc71c8f3ce",
        size: 4_272_530,
    },
];

#[cfg(all(target_os = "windows", target_arch = "aarch64"))]
pub(super) const PARTS: [Artifact<'static>; 2] = [
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-66-50001692036-1/OpenCode-Browser-CEF-158.0.7-windows-arm64.tar.zst",
        sha: "9156ef1ce4849b0d9b2238a003bcb4605ad0b9e6acbccc262b572a45ea4df0d4",
        size: 134_841_459,
    },
    Artifact {
        url: "https://opencode.ai/files/bin/latest-158.0.7-71-50590698728-1/OpenCode-Browser-Engine-Wrapper-158.0.7.71-windows-arm64.tar.zst",
        sha: "0ef6c51aad1b7de6d0bc573c7e254073470d36f5e74667f623691751cd3899d9",
        size: 2_681_162,
    },
];
