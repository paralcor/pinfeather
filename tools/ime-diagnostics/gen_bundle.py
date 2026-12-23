"""Regenerate work/BUNDLE.json from the current offline parent-path sources (synthetic metadata only)."""
import hashlib
import json
from pathlib import Path

WORK=Path(__file__).resolve().parent/'work'
BUNDLE_FILES=('supervise.py','process_adapter.py','win32_queries.py','native_wiring.py','proof_reader.py',
              'protocol_v4/__init__.py','protocol_v4/capability_reader.py','protocol_v4/capability_assembly.py',
              'protocol_v4/frozen_registration_reader.py')

if __name__=='__main__':
    files={}
    for name in BUNDLE_FILES:
        assert not (WORK/name).is_symlink()
        files[name]=hashlib.sha256((WORK/name).read_bytes()).hexdigest().upper()
    bundle={'schema_version':1,'scope':'synthetic-parent-integration-offline-v1',
            'round_id':'b6d2f4a8-3c51-4e2a-9f7d-1a8c0e5b3d42',
            'mode':'synthetic_offline_fake_dependencies','native_execution_authorized':False,'files':files}
    (WORK/'BUNDLE.json').write_text(json.dumps(bundle,indent=2)+'\n',encoding='utf-8')
    print(json.dumps({'written':'work/BUNDLE.json','files_verified':len(files)}))
