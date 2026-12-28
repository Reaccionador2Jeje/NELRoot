const repo = "Reaccionador2Jeje/NELRoot";
const hex = /^[a-f0-9]{64}$/;
const json = (data,status=200) => Response.json(data,{status});
const fail = (message,status) => json({error:message},status);
const digest = async bytes => Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",bytes)),x=>x.toString(16).padStart(2,"0")).join("");
async function catalog(env) {
 const c=await env.HUB.get("catalog","json");
 if(!c || c.schema_version!==1 || !Array.isArray(c.images)) throw new Error("Catalog unavailable");
 return c;
}
export default {async fetch(request,env){
 try {
 const u=new URL(request.url), p=u.pathname;
 if(request.method!=="GET") return fail("Read-only mirror",405);
 if(p==="/healthz"){await catalog(env);return json({service:"NELRoot Image Hub",status:"ok",storage:"github-releases",api_version:1});}
 if(p==="/v1/catalog"){const c=await catalog(env);return json({...c,images:c.images.map(e=>({...e,manifest_url:u.origin+"/v1/manifests/"+e.manifest_sha256}))});}
 const m=p.match(/^\/v1\/(manifests|artifacts)\/([a-f0-9]{64})$/);
 if(!m)return fail("Not found",404);
 const [,kind,id]=m;
 if(kind==="manifests"){
 const bytes=await env.HUB.get("manifest:"+id,"arrayBuffer");
 if(!bytes)return fail("Manifest not found",404);
 if(await digest(bytes)!==id)return fail("Manifest integrity failure",502);
 return new Response(bytes,{headers:{"Content-Type":"application/json","Cache-Control":"public, max-age=31536000, immutable"}});
 }
 const asset=await env.HUB.get("artifact:"+id);
 if(!asset)return fail("Artifact not found",404);
 const a=new URL(asset);
 if(a.origin!=="https://github.com" || !a.pathname.startsWith("/"+repo+"/releases/download/"))return fail("Invalid artifact location",502);
 return Response.redirect(a.href,302);
 }catch(e){return fail("Hub storage unavailable",503);}
}};
