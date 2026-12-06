// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 the sco-core contributors

#define SCO_PLUGIN_TARGET_API_MINOR 0
#include "scosdk/plugin.hpp"

// Link the macro's real query into test_plugins independently of the C loader fixtures.
SCO_PLUGIN(sco::sdk::Plugin, "abi_v10_macro", "1.0.0", "tests");
