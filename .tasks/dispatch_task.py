import subprocess
import sys
import os

def run_task(files, message, log_path=None):
    cmd = ['opencode.cmd', 'run', '--auto']
    for f in files:
        cmd.extend(['-f', f])
    cmd.append('--')
    cmd.append(message)
    
    print(f"Executing: {' '.join(cmd[:6])} ...")
    
    if log_path:
        os.makedirs(os.path.dirname(log_path), exist_ok=True)
        with open(log_path, 'w', encoding='utf-8') as log_file:
            process = subprocess.Popen(
                cmd,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding='utf-8',
                errors='replace'
            )
            for line in process.stdout:
                sys.stdout.write(line)
                sys.stdout.flush()
                log_file.write(line)
                log_file.flush()
            process.wait()
            return process.returncode
    else:
        res = subprocess.run(
            cmd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding='utf-8',
            errors='replace'
        )
        print(res.stdout)
        if res.stderr:
            print("STDERR:", res.stderr)
        return res.returncode

if __name__ == '__main__':
    sys.stdout.reconfigure(encoding='utf-8')
    if len(sys.argv) < 3:
        print("Usage: python dispatch_task.py <task_file> <message> [log_path]")
        sys.exit(1)
    task_file = sys.argv[1]
    msg = sys.argv[2]
    log = sys.argv[3] if len(sys.argv) > 3 else None
    ret = run_task([task_file], msg, log)
    sys.exit(ret)
