import importlib.machinery
import importlib.util
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True


source = Path('/usr/local/bin/fastgpu-vscode')
if not source.exists():
    source = Path(__file__).resolve().parents[1] / 'docker/vscode.py'
loader = importlib.machinery.SourceFileLoader('vscode', str(source))
spec = importlib.util.spec_from_loader(loader.name, loader)
vscode = importlib.util.module_from_spec(spec)
loader.exec_module(vscode)


class VSCodeStorageTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        root = Path(self.directory.name)
        self.local = root / 'local/server'
        self.state = root / 'volume/state'
        self.link = root / 'volume/home/.vscode-server'
        self.local.parent.mkdir(parents=True)
        self.link.parent.mkdir(parents=True)
        self.paths = patch.multiple(vscode, LOCAL=self.local, STATE=self.state, LINK=self.link)
        self.paths.start()
        self.addCleanup(self.paths.stop)

    def new_pod(self):
        shutil.rmtree(self.local.parent)
        self.local.parent.mkdir()
        vscode.initialize()

    def test_migration_and_restore_keep_extensions_and_live_settings(self):
        extension = self.link / 'extensions/example/data'
        extension.mkdir(parents=True)
        (extension / 'asset.json').write_text('extension resource')
        settings = self.link / 'data/User/settings.json'
        settings.parent.mkdir(parents=True)
        settings.write_text('original settings')
        vscode.initialize()
        self.assertEqual(self.link.resolve(), self.local)
        self.assertEqual((self.link / 'data').resolve(), self.state / 'data')
        self.assertEqual(len(list(self.state.glob('legacy-*/server'))), 1)
        settings.write_text('new settings after the checkpoint')
        with tarfile.open(self.state / 'server.tar') as archive:
            names = archive.getnames()
            self.assertIn('extensions/example/data/asset.json', names)
            self.assertFalse(any(name == 'data' or name.startswith('data/') for name in names))
        self.new_pod()
        self.assertEqual((extension / 'asset.json').read_text(), 'extension resource')
        self.assertEqual(settings.read_text(), 'new settings after the checkpoint')
        vscode.initialize()
        self.assertEqual(settings.read_text(), 'new settings after the checkpoint')

    def test_failed_checkpoint_keeps_the_last_complete_archive(self):
        vscode.initialize()
        extension = self.link / 'extensions'
        extension.mkdir()
        asset = extension / 'example.json'
        asset.write_text('previous version')
        vscode.backup()
        saved = (self.state / 'server.tar').read_bytes()
        asset.write_text('new incomplete version')
        with patch.object(tarfile.TarFile, 'add', side_effect=OSError('write failed')):
            with self.assertRaises(OSError):
                vscode.backup()
        self.assertEqual((self.state / 'server.tar').read_bytes(), saved)
        self.assertEqual(list(self.state.glob('.server-*')), [])
        self.new_pod()
        self.assertEqual(asset.read_text(), 'previous version')

    def test_custom_server_symlink_is_not_overwritten(self):
        custom = self.local.parent / 'custom'
        custom.mkdir()
        self.link.symlink_to(custom, target_is_directory=True)
        with self.assertRaises(RuntimeError):
            vscode.initialize()
        self.assertEqual(self.link.resolve(), custom)


if __name__ == '__main__':
    unittest.main()
