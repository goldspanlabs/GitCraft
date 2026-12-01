import AppKit
import SwiftUI

/// Settings ▸ GitHub: sign in via GitHub OAuth Device Flow (same org-compatible flow as Tower/Fork)
/// or with a personal access token, stored in the macOS Keychain.
struct GitHubSettingsView: View {
    @ObservedObject private var auth = GitHubAuthManager.shared
    @State private var showTokenFallback = false
    @State private var personalAccessToken = ""
    @State private var copiedCode = false

    var body: some View {
        Form {
            Section {
                switch auth.state {
                case .signedOut:
                    signedOutContent
                case .requestingCode:
                    HStack(spacing: 10) {
                        ProgressView()
                            .controlSize(.small)
                        Text("Requesting verification code from GitHub…")
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Cancel") { auth.cancelSignIn() }
                    }
                case .awaitingAuthorization(let code):
                    awaitingAuthorizationContent(code)
                case .verifyingToken:
                    HStack(spacing: 10) {
                        ProgressView()
                            .controlSize(.small)
                        Text("Verifying GitHub account…")
                            .foregroundStyle(.secondary)
                    }
                case .signedIn(let account):
                    signedInContent(account)
                case .failed(let message):
                    VStack(alignment: .leading, spacing: 10) {
                        Label(message, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                            .font(.callout)
                        signedOutContent
                    }
                }
            } header: {
                Text("GitHub Account")
            }

            if !auth.isSignedIn {
                Section {
                    DisclosureGroup("Sign in with a Personal Access Token", isExpanded: $showTokenFallback) {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("Useful for organizations with strict OAuth policies or local development. Requires the repo scope (or Pull requests: Read & write).")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            HStack(spacing: 8) {
                                SecureField("ghp_… or github_pat_…", text: $personalAccessToken)
                                    .textFieldStyle(.roundedBorder)
                                Button("Sign In") {
                                    let token = personalAccessToken
                                    personalAccessToken = ""
                                    Task { await auth.signInWithPersonalAccessToken(token) }
                                }
                                .disabled(
                                    personalAccessToken.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                                        || auth.state == .verifyingToken
                                )
                            }
                        }
                        .padding(.top, 6)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .scrollDisabled(true)
        .frame(width: SettingsLayout.width)
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private var signedOutContent: some View {
        HStack(alignment: .center) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Connect your GitHub account")
                Text("View pull request review comments, post replies, and request reviews across your repositories and organizations.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 12)
            Button("Sign In with GitHub…") {
                copiedCode = false
                auth.startDeviceFlow()
            }
            .disabled(!auth.isOAuthConfigured)
        }
        if !auth.isOAuthConfigured {
            Text("Set GitHubOAuthClientID in Info.plist (or GITCRAFT_GITHUB_CLIENT_ID) to enable browser sign-in, or use a Personal Access Token below.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func awaitingAuthorizationContent(_ code: GitHubDeviceCode) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Enter this one-time code on GitHub to authorize GitCraft:")
                .font(.callout)

            HStack(spacing: 10) {
                Text(code.userCode)
                    .font(.system(size: 18, weight: .semibold, design: .monospaced))
                    .textSelection(.enabled)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 6))

                Button(copiedCode ? "Copied" : "Copy Code") {
                    Clipboard.copy(code.userCode)
                    copiedCode = true
                }

                Button("Open GitHub…") {
                    Clipboard.copy(code.userCode)
                    copiedCode = true
                    NSWorkspace.shared.open(code.verificationURI)
                }
                .buttonStyle(.borderedProminent)
            }

            HStack(spacing: 8) {
                ProgressView()
                    .controlSize(.small)
                Text("Waiting for authorization at \(code.verificationURI.absoluteString)…")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button("Cancel") {
                    auth.cancelSignIn()
                }
            }
        }
    }

    private func signedInContent(_ account: GitHubAccount) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(account.displayName)
                        .font(.headline)
                    Text("@\(account.login) · \(account.host)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button("Sign Out", role: .destructive) {
                    auth.signOut(host: account.host)
                }
            }
            if let error = auth.signOutError {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.red)
                    .font(.caption)
            }
        }
    }
}
