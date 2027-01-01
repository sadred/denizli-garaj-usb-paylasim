
$ErrorActionPreference='Stop'
$src = @"
using System;
using System.Runtime.InteropServices;

public static class PduH {
  const string D = @"C:\Program Files (x86)\Softing\D-PDU API\1.20.042\VeCom\PDUAPI_SoftingAG_1.20.042.dll";

  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUConstruct(IntPtr opt, IntPtr tag);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestruct();
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetModuleIds(out IntPtr list);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleConnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleDisconnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetResourceIds(uint hMod, IntPtr pRscData, out IntPtr list);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetObjectId(uint objt, [MarshalAs(UnmanagedType.LPStr)] string name, out uint id);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestroyItem(IntPtr item);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUCreateComLogicalLink(uint hMod, ref PDU_RSC_DATA rsc, uint resourceId, IntPtr tag, out uint hCLL, ref PDU_FLAG_DATA flags);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestroyComLogicalLink(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUConnect(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDisconnect(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetUniqueRespIdTable(uint hMod, uint hCLL, out IntPtr tbl);

  [StructLayout(LayoutKind.Sequential)] public struct PDU_PIN_DATA { public uint DLCPinNumber; public uint DLCPinTypeId; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_RSC_DATA { public uint BusTypeId; public uint ProtocolId; public uint NumPinData; public IntPtr pDLCPinData; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_FLAG_DATA { public uint NumFlagBytes; public IntPtr pFlagData; }

  public static string Run() {
    var sb = new System.Text.StringBuilder();
    try {
      uint r = PDUConstruct(IntPtr.Zero, IntPtr.Zero);
      sb.AppendLine("construct=" + r);
      System.Threading.Thread.Sleep(1500);
      IntPtr list = IntPtr.Zero;
      r = PDUGetModuleIds(out list);
      sb.AppendLine("getModuleIds=" + r);
      if (r != 0 || list == IntPtr.Zero) return sb.ToString();
      int num = Marshal.ReadInt32(list, 4);
      IntPtr arr = Marshal.ReadIntPtr(list, 8);
      uint hMod = 0;
      for (int i = 0; i < num; i++) {
        IntPtr p = new IntPtr(arr.ToInt32() + i * 20);
        uint mt = (uint)Marshal.ReadInt32(p, 0);
        uint hm = (uint)Marshal.ReadInt32(p, 4);
        string nm = Marshal.PtrToStringAnsi(Marshal.ReadIntPtr(p, 8));
        sb.AppendLine("  mod type=0x" + mt.ToString("X") + " hMod=" + hm + " name=" + nm);
        if (mt == 531) hMod = hm;
      }
      if (hMod == 0) { sb.AppendLine("VAS modul yok"); return sb.ToString(); }

      r = PDUModuleConnect(hMod);
      sb.AppendLine("moduleConnect=" + r);
      if (r != 0) { PDUDestruct(); return sb.ToString(); }

      // --- kaynaklar
      IntPtr rl = IntPtr.Zero;
      r = PDUGetResourceIds(hMod, IntPtr.Zero, out rl);
      sb.AppendLine("getResourceIds=" + r);
      if (r == 0 && rl != IntPtr.Zero) {
        int nm = Marshal.ReadInt32(rl, 4);
        IntPtr ra = Marshal.ReadIntPtr(rl, 8);
        sb.AppendLine("  rscItems=" + nm);
        for (int i = 0; i < nm; i++) {
          IntPtr it = new IntPtr(ra.ToInt32() + i * 12);
          uint h = (uint)Marshal.ReadInt32(it, 0);
          int nid = Marshal.ReadInt32(it, 4);
          IntPtr pa = Marshal.ReadIntPtr(it, 8);
          var ids = new System.Collections.Generic.List<string>();
          for (int k = 0; k < nid; k++) ids.Add("0x" + ((uint)Marshal.ReadInt32(new IntPtr(pa.ToInt32() + k * 4))).ToString("X8"));
          sb.AppendLine("  hMod=" + h + " n=" + nid + " ids=" + string.Join(",", ids.ToArray()));
        }
        PDUDestroyItem(rl);
      }

      // --- nesne kimlikleri
      uint bus = 0, proto = 0, pinHi = 0, pinLo = 0;
      sb.AppendLine("getObj(bus)=" + PDUGetObjectId(0x8022, "ISO_11898_2_DWCAN", out bus) + " bus=0x" + bus.ToString("X"));
      sb.AppendLine("getObj(proto)=" + PDUGetObjectId(0x8021, "ISO_15765_3_on_ISO_15765_2", out proto) + " proto=0x" + proto.ToString("X"));
      sb.AppendLine("getObj(HI)=" + PDUGetObjectId(0x8025, "HI", out pinHi) + " hi=0x" + pinHi.ToString("X"));
      sb.AppendLine("getObj(LOW)=" + PDUGetObjectId(0x8025, "LOW", out pinLo) + " lo=0x" + pinLo.ToString("X"));

      // --- CLL
      PDU_RSC_DATA rsc = new PDU_RSC_DATA();
      rsc.BusTypeId = bus; rsc.ProtocolId = proto; rsc.NumPinData = 2;
      PDU_PIN_DATA[] pins = new PDU_PIN_DATA[2];
      pins[0].DLCPinNumber = 6; pins[0].DLCPinTypeId = pinHi;
      pins[1].DLCPinNumber = 14; pins[1].DLCPinTypeId = pinLo;
      int pinSize = Marshal.SizeOf(typeof(PDU_PIN_DATA));
      IntPtr pp = Marshal.AllocHGlobal(pinSize * 2);
      for (int i = 0; i < 2; i++) Marshal.StructureToPtr(pins[i], new IntPtr(pp.ToInt32() + i * pinSize), false);
      rsc.pDLCPinData = pp;

      byte[] fl = new byte[4]; fl[0] = 0x40;
      IntPtr fp = Marshal.AllocHGlobal(4);
      Marshal.Copy(fl, 0, fp, 4);
      PDU_FLAG_DATA flags = new PDU_FLAG_DATA(); flags.NumFlagBytes = 4; flags.pFlagData = fp;

      uint hCLL = 0;
      r = PDUCreateComLogicalLink(hMod, ref rsc, 0xFFFFFFFE, IntPtr.Zero, out hCLL, ref flags);
      sb.AppendLine("createCLL=" + r + " hCLL=" + hCLL);
      if (r == 0) {
        IntPtr tbl = IntPtr.Zero;
        uint rr = PDUGetUniqueRespIdTable(hMod, hCLL, out tbl);
        sb.AppendLine("getUniqueRespIdTable=" + rr);
        if (rr == 0 && tbl != IntPtr.Zero) {
          sb.AppendLine("  tbl NumEntries=" + Marshal.ReadInt32(tbl, 4));
          PDUDestroyItem(tbl);
        }
        uint rc = PDUConnect(hMod, hCLL);
        sb.AppendLine("PDUConnect=" + rc);
        if (rc == 0) {
          uint rd = PDUDisconnect(hMod, hCLL);
          sb.AppendLine("PDUDisconnect=" + rd);
        }
        sb.AppendLine("destroyCLL=" + PDUDestroyComLogicalLink(hMod, hCLL));
      }
      sb.AppendLine("moduleDisconnect=" + PDUModuleDisconnect(hMod));
      sb.AppendLine("destruct=" + PDUDestruct());
    } catch (Exception ex) {
      sb.AppendLine("EX " + ex.ToString());
    }
    return sb.ToString();
  }
}
"@
Add-Type -TypeDefinition $src
"--- D-PDU API: modul -> kaynak -> CLL -> Connect ---"
[PduH]::Run()
