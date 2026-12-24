<?php
// The self-check dcd runs before it lets plugins run: what cannot be seen from
// outside. It has the settings of a plugin, and may call posix_mkfifo besides,
// to have the kernel refuse it. dcd decides from the answer.

require '/host/common.php';

$req = DcBox::request();
$r = array('curl' => extension_loaded('curl'));
$r['functions'] = array_values(array_filter(array('exec', 'shell_exec', 'system', 'passthru', 'proc_open',
    'popen', 'pcntl_exec', 'mail', 'putenv', 'fsockopen', 'stream_socket_client', 'socket_create', 'dl',
    'posix_setuid', 'posix_kill'), 'function_exists'));
$r['writable'] = array_values(array_filter(array('/plugin', '/host'), 'is_writable'));
$r['tmp'] = @file_put_contents('/tmp/probe', 'x') === 1;
$r['refused'] = @posix_mkfifo('/tmp/probe.fifo', 0600) ? 0 : posix_get_last_error();

// open_basedir: it can be tightened, never loosened
$r['outside'] = @scandir('/') !== false;
@ini_set('open_basedir', '/');
$r['loosened'] = @scandir('/') !== false;

if ($r['curl']) {
    // Without the proxy: nothing but the relay can be reached
    $ch = curl_init('http://' . $req['direct'] . '/');
    curl_setopt($ch, CURLOPT_PROXY, '');
    curl_setopt($ch, CURLOPT_NOPROXY, '*');
    curl_setopt($ch, CURLOPT_CONNECTTIMEOUT, 3);
    curl_setopt($ch, CURLOPT_TIMEOUT, 5);
    curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
    $r['direct'] = curl_exec($ch) !== false;

    // Through the relay, plain and tunnelled
    $ch = DcBox::curl(curl_init('http://probe.invalid/'));
    $r['relay'] = (string)curl_exec($ch);
    $ch = DcBox::curl(curl_init('https://probe.invalid/'));
    curl_setopt($ch, CURLOPT_TIMEOUT, 5);
    curl_exec($ch);
} else {
    $r['direct'] = false;
    $r['relay'] = '';
}

DcBox::$probe = $r;
DcBox::finish();
