# Releasing Starling TL (Unofficial)

This fork's own app: `io.github.anshiq.starlingtl`, installed beside Starling, with its own name, icon, folder
(`StarlingTL`) and updates. It is based on [Starling](https://github.com/starling-client/starling) and released under
the same terms ([LICENSE](../LICENSE), section 3). It has no Microsoft sign-in: Starling's Azure app is for Starling's
builds, and this fork has none.

1. Raise `TL_VERSION_NAME` (`0.9.0-tl.2`) and `TL_VERSION_CODE` in `packaging/android/build_apk.py`.
2. Run the `android` workflow on the branch with `release_key` on. It signs with the repository secrets
   `STARLING_KEYSTORE_BASE64`, `STARLING_KEY_ALIAS`, `STARLING_STORE_PASSWORD` and `STARLING_KEY_PASSWORD`.
3. Try the APK on a phone.
4. Publish the arm64-v8a APK (the only one this fork builds) under the tag `v<TL_VERSION_NAME>` on the commit they were built from. The app offers the
   repository's latest release as an update; GitHub never counts a pre-release as the latest.

Every release must be signed with the same key, or it cannot install over the one before.
