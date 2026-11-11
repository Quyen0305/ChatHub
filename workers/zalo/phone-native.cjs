'use strict';
// Run only under installed Zalo's Node runtime; never require its application bundle.
const fs=require('node:fs');
const crypto=require('node:crypto');
const path=require('node:path');
let input='';
process.stdin.setEncoding('utf8');
process.stdin.on('data',chunk=>{input+=chunk;if(input.length>32*1024*1024)process.exit(2);});
process.stdin.on('end',()=>{
  try {
    const request=JSON.parse(input),addon=require(request.addon);
    let result;
    if(request.op==='probe') {
      if(typeof addon.decompressAndDecryptDb!=='function'||typeof addon.decompressAndDecryptDb_V2!=='function'||typeof addon.parseBinNet!=='function')throw new Error('Incompatible addon');
      result={ok:true};
    } else if(request.op==='decode') {
      const key=crypto.privateDecrypt({key:request.privateKey,padding:crypto.constants.RSA_PKCS1_PADDING},Buffer.from(request.encryptedKey,'base64'));
      result=request.format===1
        ?addon.decompressAndDecryptDb_V2(request.input,path.join(request.output,path.sep),key.toString('hex').toUpperCase(),()=>{})
        :addon.decompressAndDecryptDb(request.input,request.output,key.toString('base64'));
      key.fill(0);
      if(result?.result!==0)throw new Error('Native decoder rejected archive');
      result={ok:true};
    } else if(request.op==='parse') {
      result=request.blobs.map(blob=>blob?addon.parseBinNet(Buffer.from(blob,'base64')):null);
    } else throw new Error('Unknown native operation');
    // Native code writes arbitrary stdout. Parent accepts this unique framed line only.
    process.stdout.write('\nCHATHUB_NATIVE:'+JSON.stringify(result)+'\n');
  } catch {process.stdout.write('\nCHATHUB_NATIVE:{"ok":false}\n');process.exitCode=1;}
});
