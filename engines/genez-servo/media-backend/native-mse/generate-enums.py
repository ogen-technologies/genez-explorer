#!/usr/bin/env python3
"""Regenerate checked-in enum types with GLib's glib-mkenums (2.88.0)."""
import argparse
import subprocess
import pathlib
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--glib-mkenums', default='glib-mkenums')
tool = parser.parse_args().glib_mkenums
base = pathlib.Path(__file__).resolve().parent / 'gst/mse' 
for name,headers,decorator in [('mse-enumtypes',['gstmediasource.h','gstsourcebuffer.h','gstsourcebufferlist.h','gstmsesrc.h'], 'GST_MSE_API'),('mse-enumtypes-private',['gstmediasourcetrack-private.h'], 'GST_MSE_PRIVATE')]:
 h=subprocess.check_output([tool,'--fhead','#pragma once\n#include <gst/mse/mse-prelude.h>\nG_BEGIN_DECLS\n','--eprod',decorator+' GType @enum_name@_get_type (void);\n#define @ENUMPREFIX@_TYPE_@ENUMSHORT@ (@enum_name@_get_type())\n','--ftail','G_END_DECLS\n',*headers],cwd=base)
 c=subprocess.check_output([tool,'--fhead','#include "'+name+'.h"\n'+''.join('#include "'+p+'"\n' for p in headers),'--vhead','GType\n@enum_name@_get_type (void)\n{\n  static gsize type_id = 0;\n  if (g_once_init_enter (&type_id)) {\n    static const G@Type@Value values[] = {\n','--vprod','      { @VALUENAME@, "@VALUENAME@", "@valuenick@" },\n','--vtail','      {0, NULL, NULL}\n    };\n    GType registered = g_@type@_register_static ("@EnumName@", values);\n    g_once_init_leave (&type_id, registered);\n  }\n  return type_id;\n}\n',*headers],cwd=base)
 (base/(name+'.h')).write_bytes(h);(base/(name+'.c')).write_bytes(c)
