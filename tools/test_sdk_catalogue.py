#!/usr/bin/env python3
"""Synthetic refusal tests for the compiler-backed SDK catalogue gate."""
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import sdk_catalogue as catalogue

ROOT = Path(__file__).resolve().parents[1]
SHA = '0123456789abcdef0123456789abcdef01234567'


class InventoryVocabularyTests(unittest.TestCase):
    def test_inventory_layout_tolerates_windows_min_macro(self):
        source = (ROOT / 'src/game/services/inventory_layout.cpp').read_text(encoding='utf-8')
        marker = 'namespace sco::game::services::inventory_layout {'
        self.assertEqual(source.count(marker), 1)
        source = source.replace(marker, '#define min(a, b) windows_min_macro_must_not_expand(a, b)\n' + marker)
        clang = catalogue.find_clang()
        self.assertIsNotNone(clang)
        with tempfile.TemporaryDirectory(prefix='inventory_min_macro_') as directory:
            path = Path(directory) / 'inventory_layout.cpp'
            args = [clang, '-x', 'c++', '-std=c++20', '-I', str(ROOT / 'include'), '-I', str(ROOT / 'src'),
                    '-I', str(ROOT / 'src/game/services'), '-fsyntax-only', str(path)]
            path.write_text(source, encoding='utf-8')
            result = subprocess.run(args, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            old = '(std::min)(frame.info.count, capacity)'
            self.assertEqual(source.count(old), 1)
            path.write_text(source.replace(old, 'std::min(frame.info.count, capacity)'), encoding='utf-8')
            self.assertNotEqual(subprocess.run(args, capture_output=True).returncode, 0)

    def test_managed_vocabulary_matches_all_public_categories(self):
        header = (ROOT / 'include/sc_inventory.h').read_text(encoding='utf-8')
        managed = (ROOT / 'sdk/csharp/Sco.Sdk/Game/Inventory.cs').read_text(encoding='utf-8')
        ordinals = {symbol: int(value) for symbol, value in
                    re.findall(r'\b(SC_ITEM_TYPE_\w+)\s*=\s*(\d+)\s*[,}]', header)}
        expected = {int(ordinals[symbol]): name for symbol, name in
                    re.findall(r'case (SC_ITEM_TYPE_\w+): return "([^"]+)";', header)}
        self.assertEqual(set(expected), set(range(192)))
        body = managed.split('public enum ScItemType : uint', 1)[1].split('}', 1)[0]
        actual = {int(value): name for name, value in re.findall(r'\b(\w+) = (\d+),', body)}
        self.assertEqual(actual, expected)
        self.assertIn('Unknown = 0xFFFFFFFFu', body)
        self.assertIn('verified on Star Citizen 4.10.197.2878', header)
        self.assertIn('VerifiedBuild = "4.10.197.2878"', managed)


class FindClangTests(unittest.TestCase):
    def test_clang_env_wins(self):
        with mock.patch.dict(os.environ, {'CLANG': 'custom-clang'}):
            self.assertEqual(catalogue.find_clang(), 'custom-clang')

    def test_path_beats_install_locations(self):
        with mock.patch.dict(os.environ, {}, clear=False), mock.patch.object(
                catalogue.shutil, 'which', return_value='/on/path/clang'):
            os.environ.pop('CLANG', None)
            self.assertEqual(catalogue.find_clang(), '/on/path/clang')

    def test_non_windows_does_not_search_install_locations(self):
        with tempfile.TemporaryDirectory() as local:
            exe = Path(local) / 'Microsoft/WinGet/Packages/X.LLVM-MinGW/p/bin/clang.exe'
            exe.parent.mkdir(parents=True)
            exe.write_text('', encoding='utf-8')
            env = {'LOCALAPPDATA': local}
            with mock.patch.dict(os.environ, env), mock.patch.object(
                    catalogue.shutil, 'which', return_value=None), mock.patch.object(
                    catalogue.sys, 'platform', 'linux'):
                os.environ.pop('CLANG', None)
                self.assertIsNone(catalogue.find_clang())

    def test_windows_falls_back_to_winget_llvm(self):
        with tempfile.TemporaryDirectory() as local:
            exe = Path(local) / 'Microsoft/WinGet/Packages/X.LLVM-MinGW/p/bin/clang.exe'
            exe.parent.mkdir(parents=True)
            exe.write_text('', encoding='utf-8')
            env = {'LOCALAPPDATA': local, 'ProgramFiles': str(Path(local) / 'none'),
                   'ProgramFiles(x86)': str(Path(local) / 'none')}
            with mock.patch.dict(os.environ, env), mock.patch.object(
                    catalogue.shutil, 'which', return_value=None), mock.patch.object(
                    catalogue.sys, 'platform', 'win32'):
                os.environ.pop('CLANG', None)
                self.assertEqual(Path(catalogue.find_clang()), exe)


class CatalogueTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='sdk_catalogue_test_')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        paths = {'docs/contracts.md', 'sdk/VERSION', 'sdk/status_registry.json'}
        paths.update(p.relative_to(ROOT).as_posix() for p in (ROOT / 'include').glob('*.h'))
        paths.update(p.relative_to(ROOT).as_posix() for p in (ROOT / 'sdk/contracts').glob('*.json'))
        for record in catalogue.load_records(ROOT):
            paths.update(record['examples'] + record['tests'])
            for mapping in record['language_mappings'].values():
                paths.update(e['path'] for e in mapping['evidence'])
        for path in paths:
            dest = self.root / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / path, dest)

    def record(self, symbol, change):
        for path in (self.root / 'sdk/contracts').glob('*.json'):
            data = json.loads(path.read_text(encoding='utf-8'))
            for record in data['records']:
                if record['symbol'] == symbol:
                    change(record)
                    path.write_text(catalogue.encoded(data), encoding='utf-8')
                    return
        self.fail('test symbol not found')

    def refuses(self, reason):
        with self.assertRaisesRegex(catalogue.CatalogueError, reason):
            catalogue.validate(self.root)

    def header_change(self, name, before, after):
        path = self.root / 'include' / name
        source = path.read_text(encoding='utf-8')
        self.assertEqual(source.count(before), 1)
        path.write_text(source.replace(before, after), encoding='utf-8')

    def test_inventory_nested_prefix_exposes_inherited_and_new_members(self):
        inventory = catalogue.header_inventory(self.root)
        self.assertEqual(inventory['tables']['sc_inventory_v1']['version_macro'],
                         'SC_INVENTORY_SERVICE_VERSION_1_1')
        tail = inventory['tables']['sc_inventory_v1_2']
        self.assertEqual(tail['members'], ['base.snapshot', 'snapshot_layout'])
        self.assertEqual((tail['size'], tail['version_macro']), (24, 'SC_INVENTORY_SERVICE_VERSION_1_2'))
        methods = {r['symbol']: r for r in inventory['methods']}
        self.assertEqual(methods['sc_inventory_v1_2.base.snapshot']['member_extent'], 16)
        self.assertEqual(methods['sc_inventory_v1_2.snapshot_layout']['member_extent'], 24)

    def test_nested_prefix_must_start_at_zero(self):
        self.header_change('sc_inventory.h', '    sc_inventory_v1 base; /* offset zero;',
                           '    uint64_t not_prefix;\n    sc_inventory_v1 base; /* offset zero;')
        with self.assertRaisesRegex(catalogue.CatalogueError, 'leading size'):
            catalogue.header_inventory(self.root)

    def test_separate_storage_metadata_major_keeps_legacy_route(self):
        inventory = catalogue.header_inventory(self.root)
        legacy = inventory['tables']['sco_storage_v1']
        metadata = inventory['tables']['sco_storage_v2']
        self.assertEqual((legacy['service'], legacy['version_macro'], legacy['size']),
                         ('sco.storage', 'SCO_STORAGE_VERSION_1_1', 144))
        self.assertEqual((metadata['service'], metadata['version_macro'], metadata['size']),
                         ('sco.storage.metadata', 'SCO_STORAGE_V2_VERSION_2_0', 40))
        self.assertEqual(metadata['members'], ['owner_info', 'next_table', 'row_count', 'quota_info'])

    def test_nested_prefix_must_be_a_real_callback_table(self):
        self.header_change('sc_inventory.h', 'typedef struct sc_inventory_v1_2 {',
                           'typedef struct fake_inventory_prefix { uint32_t size; uint32_t pad; } fake_inventory_prefix;\n'
                           'typedef struct sc_inventory_v1_2 {')
        self.header_change('sc_inventory.h', '    sc_inventory_v1 base; /* offset zero;',
                           '    fake_inventory_prefix base; /* offset zero;')
        with self.assertRaisesRegex(catalogue.CatalogueError, 'leading size'):
            catalogue.header_inventory(self.root)

    def test_baseline_matches_header_count(self):
        records, extracted = catalogue.validate(self.root)
        self.assertEqual(len(records), len(extracted['methods']))
        self.assertEqual(len(records), 235)
        self.assertEqual(len(extracted['tables']), 49)
        self.assertEqual(sum(len(t['members']) for t in extracted['tables'].values()), 232)
        self.assertEqual(extracted['tables']['sc_relocation_v1']['size'], 32)
        self.assertEqual(extracted['tables']['sc_relocation_v1_1']['size'], 40)
        self.assertEqual(extracted['tables']['sc_relocation_v1_1']['members'],
                         ['request', 'cancel', 'status', 'request_position'])
        self.assertEqual(extracted['tables']['sc_asop_selection_v1']['members'],
                         ['state', 'refresh', 'rows', 'acquire', 'release', 'replace', 'status'])
        wave3 = {
            'sc_mining_v1': (['request', 'state'], 'tests/abi_catalogue_mining.c', 'tests/test_mining.cpp'),
            'sc_private_session_v1': (['request_host', 'request_join', 'leave', 'get_state'],
                                      'tests/abi_private_session.c', 'tests/test_net_control.cpp'),
        }
        clang = catalogue.find_clang()
        assert clang is not None, 'Clang is required for catalogue C layout evidence'
        for table, (members, c_test, cpp_test) in wave3.items():
            self.assertEqual(extracted['tables'][table]['members'], members)
            for record in (r for r in records if r['table'] == table):
                self.assertEqual({lang: route['status'] for lang, route in record['language_mappings'].items()},
                                 {'c': 'direct', 'cpp': 'direct', 'csharp': 'unsupported', 'lua': 'unsupported'})
                self.assertIn(c_test, record['language_mappings']['c']['tests'])
                self.assertIn(cpp_test, record['language_mappings']['cpp']['tests'])
            # Compile the linked C layout pins as catalogue evidence, not runtime proof.
            result = subprocess.run([clang, '-std=c11', '-I', str(self.root / 'include'),
                                     '-fsyntax-only', str(self.root / c_test)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
        widgets = {r['symbol']: r for r in records if r['table'] == 'sco_widgets_v1'}
        wrapped = {'sco_widgets_v1.set_panel', 'sco_widgets_v1.remove_panel',
                   'sco_widgets_v1.update_nodes', 'sco_widgets_v1.remove_nodes', 'sco_widgets_v1.capabilities'}
        self.assertEqual(set(widgets), wrapped)
        for symbol, record in widgets.items():
            self.assertEqual({lang: route['status'] for lang, route in record['language_mappings'].items()},
                             {'c': 'direct', 'cpp': 'typed-wrapper', 'csharp': 'typed-wrapper', 'lua': 'typed-wrapper'})

    def test_new_undocumented_method(self):
        self.header_change('sco_storage.h', '} sco_storage_v1;',
                           '    int (*future_method)(void);\n} sco_storage_v1;')
        self.refuses('new undocumented method: sco_storage_v1.future_method')

    def test_new_undocumented_table(self):
        path = self.root / 'include/sco_future.h'
        path.write_text('#include "sco_api.h"\n#define SCO_FUTURE_NAME "sco.future"\n'
                        '#define SCO_FUTURE_VERSION_1_0 0x00010000u\n'
                        'typedef struct sco_future_v1 { uint32_t size; uint32_t pad; '
                        'int (*ping)(void); } sco_future_v1;\n', encoding='utf-8')
        self.refuses('new undocumented method: sco_future_v1.ping')

    def test_removed_symbol_still_documented(self):
        self.header_change('sco_storage.h',
                           'sco_result (*del)(sco_plugin* self, const char* key);', '')
        self.refuses('removed symbol still documented: sco_storage_v1.del')

    def test_signature_mismatch_in_record(self):
        self.record('sco_storage_v1.put', lambda r: r.update(signature='int (*)(void)'))
        self.refuses('signature mismatch: sco_storage_v1.put')

    def test_signature_mismatch_in_header(self):
        self.header_change('sco_storage.h',
                           'sco_result (*del)(sco_plugin* self, const char* key);',
                           'int (*del)(sco_plugin* self, const char* key);')
        self.refuses('signature mismatch: sco_storage_v1.del')

    def test_member_extent_mismatch(self):
        self.record('sco_storage_v1.put', lambda r: r.update(member_extent=8))
        self.refuses('member_extent mismatch: sco_storage_v1.put')

    def test_reordered_header_members(self):
        path = self.root / 'include/sco_settings.h'
        source = path.read_text(encoding='utf-8')
        first = 'sco_result (*get_bool)(sco_plugin* self, const char* name, int32_t* out);'
        second = 'sco_result (*get_int)(sco_plugin* self, const char* name, int64_t* out);'
        self.assertIn(first, source)
        self.assertIn(second, source)
        path.write_text(source.replace(first, 'SWAP_MARKER').replace(second, first).replace('SWAP_MARKER', second), encoding='utf-8')
        self.refuses('member_extent mismatch')

    def test_duplicate_id(self):
        records = catalogue.load_records(self.root)
        self.record(records[1]['symbol'], lambda r: r.update(id=records[0]['id']))
        self.refuses('duplicate id:')

    def test_missing_example(self):
        self.record('sco_api.has', lambda r: r['examples'].append('sdk/examples/missing.c'))
        self.refuses('referenced path missing')

    def test_missing_test(self):
        self.record('sco_api.has', lambda r: r['tests'].append('tests/missing.c'))
        self.refuses('referenced path missing')

    def test_nonexistent_csharp_typed_wrapper(self):
        self.record('sc_spawn_service_v1.spawn_as',
                    lambda r: r['language_mappings']['csharp'].update(status='typed-wrapper'))
        self.refuses('unsupported language claimed as supported: sc_spawn_service_v1.spawn_as / csharp')

    def test_csharp_raw_field_is_not_typed_wrapper(self):
        self.record('sco_api.list_commands',
                    lambda r: r['language_mappings']['csharp'].update(status='typed-wrapper'))
        self.refuses('unsupported language claimed as supported: sco_api.list_commands / csharp')

    def test_wrong_table_csharp_wrapper_evidence(self):
        evidence = {'path': 'sdk/csharp/Sco.Sdk/Game/Actors.cs',
                    'token': '_t->last_error(self, o, &n)'}
        # The token is taken from the actual adapter, but its table is not World.
        source = (self.root / evidence['path']).read_text(encoding='utf-8')
        calls = [line.strip() for line in source.splitlines() if '->last_error(' in line]
        self.assertTrue(calls)
        evidence['token'] = calls[0]
        self.record('sc_world_v1.last_error', lambda r: r['language_mappings']['csharp'].update(
            status='typed-wrapper', evidence=[evidence]))
        self.refuses('unsupported language claimed as supported: sc_world_v1.last_error / csharp')

    def test_lua_mutation_claim(self):
        self.record('sc_creative_v1.set_god_mode',
                    lambda r: r['language_mappings']['lua'].update(status='typed-wrapper'))
        self.refuses('unsupported language claimed as supported: sc_creative_v1.set_god_mode / lua')

    def test_lua_direct_ffi_claim(self):
        self.record('sc_world_v1.camera',
                    lambda r: r['language_mappings']['lua'].update(status='direct'))
        self.refuses('lua direct FFI')

    def test_language_evidence_token_missing(self):
        self.record('sco_api.has', lambda r: r['language_mappings']['cpp']['evidence'][0].update(token='missing_wrapper_token'))
        self.refuses('language evidence token missing')

    def test_stale_printed_signature_even_if_docs_and_records_agree(self):
        before = 'sco_result (*del)(sco_plugin* self, const char* key);'
        after = 'int (*del)(sco_plugin* self, const char* key);'
        self.record('sco_storage_v1.del', lambda r: r.update(buffer_contract=r['buffer_contract'].replace(before, after)))
        path = self.root / 'docs/contracts.md'
        path.write_text(path.read_text(encoding='utf-8').replace(before, after), encoding='utf-8')
        self.refuses('documented signature mismatch: sco_storage_v1.del')

    def test_documentation_drift(self):
        path = self.root / 'docs/contracts.md'
        path.write_text(path.read_text(encoding='utf-8').replace(
            'Borrowed static host string; never free.', 'Free the host string.'), encoding='utf-8')
        self.refuses('documentation/record contract mismatch: sco_api.host_version')

    def test_service_or_version_mismatch(self):
        self.record('sco_storage_v1.put', lambda r: r.update(service='sco.invented'))
        self.refuses('service mismatch: sco_storage_v1.put')

    def test_evidence_path_traversal(self):
        self.record('sco_api.has', lambda r: r['tests'].append('../outside.c'))
        self.refuses('repository-relative')

    def test_supported_language_requires_its_own_test(self):
        record = next(r for r in catalogue.load_records(ROOT) if r['symbol'] == 'sc_actors_v1.health')
        mapping = dict(record['language_mappings']['csharp'])
        mapping['tests'] = []
        with self.assertRaisesRegex(catalogue.CatalogueError, 'supported language has no test'):
            catalogue.language_check(ROOT, record, 'csharp', mapping)

    def test_csharp_cannot_use_c_layout_as_wrapper_test(self):
        record = next(r for r in catalogue.load_records(ROOT) if r['symbol'] == 'sc_actors_v1.health')
        mapping = dict(record['language_mappings']['csharp'])
        mapping['tests'] = ['tests/abi_game_actors.c']
        with self.assertRaisesRegex(catalogue.CatalogueError, 'wrong language test'):
            catalogue.language_check(ROOT, record, 'csharp', mapping)

    def test_test_path_must_be_in_record_evidence(self):
        record = next(r for r in catalogue.load_records(ROOT) if r['symbol'] == 'sc_actors_v1.health')
        mapping = dict(record['language_mappings']['cpp'])
        mapping['tests'] = ['tests/test_net.cpp']
        with self.assertRaisesRegex(catalogue.CatalogueError, 'test not in record evidence'):
            catalogue.language_check(ROOT, record, 'cpp', mapping)

    def test_invalid_source_sha(self):
        with self.assertRaisesRegex(catalogue.CatalogueError, '40-hex'):
            catalogue.build(self.root, 'main')

    def test_status_registry_digest_is_bounded_and_refuses_symlinks(self):
        registry = self.root / 'sdk/status_registry.json'
        saved = registry.read_bytes()
        self.assertEqual(catalogue.status_registry_sha256(self.root), hashlib.sha256(saved).hexdigest())
        registry.write_bytes(b'x' * (catalogue.STATUS_REGISTRY_MAX + 1))
        with self.assertRaisesRegex(catalogue.CatalogueError, 'exceeds 1 MiB'):
            catalogue.status_registry_sha256(self.root)
        registry.write_bytes(saved)
        target = self.root / 'sdk/registry-copy.json'
        target.write_bytes(saved)
        registry.unlink()
        try:
            registry.symlink_to(target)
        except (OSError, NotImplementedError):
            self.skipTest('Symlinks are unavailable on this filesystem')
        with self.assertRaisesRegex(catalogue.CatalogueError, 'must not cross a symlink'):
            catalogue.status_registry_sha256(self.root)
        registry.unlink()
        registry.write_bytes(saved)
        sdk_dir = self.root / 'sdk'
        real_sdk_dir = self.root / 'registry-dir'
        sdk_dir.rename(real_sdk_dir)
        sdk_dir.symlink_to(real_sdk_dir, target_is_directory=True)
        with self.assertRaisesRegex(catalogue.CatalogueError, 'must not cross a symlink'):
            catalogue.status_registry_sha256(self.root)

    def test_two_builds_byte_identical(self):
        header = self.root / 'include/sc_game_pack.h'
        source = header.read_text(encoding='utf-8')
        header.write_text(re.sub(r'(#define SCO_GAME_PACK_VERSION )"[^"]+"', r'\g<1>"8.79.2"', source),
                          encoding='utf-8')
        outputs = [self.root / 'first.json', self.root / 'second.json']
        for output in outputs:
            result = subprocess.run([sys.executable, str(ROOT / 'tools/sdk_catalogue.py'),
                                     'build', '--root', str(self.root), '--out', str(output),
                                     '--source-sha', SHA], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(outputs[0].read_bytes(), outputs[1].read_bytes())
        result = json.loads(outputs[0].read_bytes())
        self.assertEqual(result['source_sha'], SHA)
        self.assertEqual(result['sdk_version'], (self.root / 'sdk/VERSION').read_text(encoding='utf-8').strip())
        self.assertEqual(result['game_pack_version'], '8.79.2')
        self.assertEqual(result['schema_version'], catalogue.CATALOGUE_SCHEMA_VERSION)
        self.assertEqual(result['status_registry_sha256'], catalogue.status_registry_sha256(self.root))
        self.assertRegex(result['status_registry_sha256'], r'^[0-9a-f]{64}$')
        self.assertNotIn(str(self.root), outputs[0].read_text(encoding='utf-8'))
        self.assertEqual(set(result), {'schema_version', 'sdk_version', 'game_pack_version',
                                       'source_sha', 'status_registry_sha256', 'contract_context',
                                       'tables', 'records'})
        self.assertIn('argument-definition stride', result['contract_context']['reading_rules'])
        self.assertIn('64 open cursors', result['tables']['sco_storage_v1']['context'])


if __name__ == '__main__':
    unittest.main()
