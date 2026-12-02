#!/usr/bin/env python3
"""Exercise stdio protocol and capability flags without connecting to USB."""
import json
import selectors
import subprocess
import sys

binary = sys.argv[1]
for flags in ([], ['--allow-install'], ['--allow-writes'], ['--allow-save']):
    process = subprocess.Popen([binary, *flags], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)
    sequence = 0
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)
    def send(method, params, request=True):
        global sequence
        sequence += 1
        message = {'jsonrpc':'2.0','method':method,'params':params}
        if request:
            message['id'] = sequence
        process.stdin.write(json.dumps(message)+'\n')
        process.stdin.flush()
        if not request:
            return
        while True:
            if not selector.select(timeout=15):
                raise AssertionError(f'Timeout waiting for {method}')
            line = process.stdout.readline()
            if not line:
                raise AssertionError(f'Server exited during {method}')
            response = json.loads(line)
            if response.get('id') == sequence:
                return response
    try:
        result = send('initialize', {'protocolVersion':'2024-11-05','capabilities':{},'clientInfo':{'name':'offline-smoke','version':'1'}})
        assert 'result' in result, result
        send('notifications/initialized', {}, False)
        listing = send('tools/list', {})
        names = {tool['name'] for tool in listing['result']['tools']}
        assert {'find_empty_banks','plan_preset_install','device_connect','data_status'} <= names
        assert ('install_presets_verified' in names) == ('--allow-install' in flags)
        assert ('preset_save' in names) == ('--allow-save' in flags)
        assert ('backup_export' in names) == bool({'--allow-writes','--allow-save'} & set(flags))
        assert ('param_set' in names) == bool({'--allow-writes','--allow-save'} & set(flags))
        if '--allow-install' in flags:
            refusal = send('tools/call', {'name':'install_presets_verified','arguments':{'plan_id':'invalid','confirm':False}})
            assert refusal['result'].get('isError'), refusal
            missing = send('tools/call', {'name':'install_presets_verified','arguments':{'plan_id':'invalid','confirm':True}})
            assert missing['result'].get('isError'), missing
            extreme = send('tools/call', {'name':'plan_preset_install','arguments':{'source_path':'unused','source_setlist':2,'source_indices':[28,29,30,31],'target_setlist':2,'target_start_bank':9223372036854775807}})
            assert extreme['result'].get('isError'), extreme
        else:
            forbidden = send('tools/call', {'name':'install_presets_verified','arguments':{'plan_id':'invalid','confirm':True}})
            assert 'error' in forbidden or forbidden.get('result',{}).get('isError'), forbidden
        status = send('tools/call', {'name':'data_status','arguments':{}})
        assert 'result' in status and not status['result'].get('isError'), status
        print(f"PASS {flags or ['default']}: {len(names)} tools, protocol and capability gates")
    finally:
        process.stdin.close()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.terminate()
            process.wait(timeout=5)
        selector.close()
