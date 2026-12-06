<!-- Template for the release-block named current-release; edit here, then run tools/release_docs.py --write. -->
SDK **{{sdk_version}}**{{candidate_label}} uses Star Citizen game pack **{{game_pack_version}}** (checked against Star Citizen
{{game_patch}}, build {{game_build}}; see [game builds]({{root}}docs/game/builds.md)) and plugin ABI **{{plugin_abi}}**.
If published, download from the [`{{download_tag}}` release page]({{release_page}}) and verify the archives
against its `SHA256SUMS`. See the [release notes]({{root}}{{notes}}) and the
[SDK {{previous_version}} notes]({{root}}{{previous_notes}}) for the preceding line.
