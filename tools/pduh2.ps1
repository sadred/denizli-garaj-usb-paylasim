
$ErrorActionPreference='Stop'
$src = @"
using System;
using System.Runtime.InteropServices;

public static class PduH2 {
  const string D = @"C:\Program Files (x86)\Softing\D-PDU API\1.20.042\VeCom\PDUAPI_SoftingAG_1.20.042.dll";

  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUConstruct(IntPtr opt, IntPtr tag);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestruct();
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetModuleIds(out IntPtr list);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleConnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUModuleDisconnect(uint hMod);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetObjectId(uint objt, [MarshalAs(UnmanagedType.LPStr)] string name, out uint id);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestroyItem(IntPtr item);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUCreateComLogicalLink(uint hMod, ref PDU_RSC_DATA rsc, uint resourceId, IntPtr tag, out uint hCLL, ref PDU_FLAG_DATA flags);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDestroyComLogicalLink(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUConnect(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUDisconnect(uint hMod, uint hCLL);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDURegisterEventCallback(uint hMod, uint hCLL, IntPtr cb);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUGetEventItem(uint hMod, uint hCLL, out IntPtr item);
  [DllImport(D, CallingConvention=CallingConvention.StdCall)] public static extern uint PDUStartComPrimitive(uint hMod, uint hCLL, uint CoPType, uint CoPDataSize, byte[] pCoPData, ref PDU_COP_CTRL_DATA pCopCtrlData, IntPtr pCoPTag, out uint phCoP);

  [StructLayout(LayoutKind.Sequential)] public struct PDU_PIN_DATA { public uint DLCPinNumber; public uint DLCPinTypeId; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_RSC_DATA { public uint BusTypeId; public uint ProtocolId; public uint NumPinData; public IntPtr pDLCPinData; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_FLAG_DATA { public uint NumFlagBytes; public IntPtr pFlagData; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_EXP_RESP_DATA { public uint ResponseType; public uint AcceptanceId; public uint NumMaskPatternBytes; public IntPtr pMaskData; public IntPtr pPatternData; public uint NumUniqueRespIds; public IntPtr pUniqueRespIds; }
  [StructLayout(LayoutKind.Sequential)] public struct PDU_COP_CTRL_DATA { public uint Time; public int NumSendCycles; public int NumReceiveCycles; public uint TempParamUpdate; public PDU_FLAG_DATA TxFlag; public uint NumPossibleExpectedResponses; public IntPtr pExpectedResponseArray; }

  [UnmanagedFunctionPointer(CallingConvention.StdCall)]
  public delegate void EvCb(uint eventType, uint hMod, uint hCLL, IntPtr pCllTag, IntPtr pAPITag);
  static EvCb _cb = new EvCb(OnEvt);
  static int evtCount = 0;
  static void OnEvt(uint et, uint hm, uint hc, IntPtr a, IntPtr b) { evtCount++; }

  static string Hex(IntPtr p, int n) {
    if (p == IntPtr.Zero) return "(null)";
    byte[] b = new byte[n];
    Marshal.Copy(p, b, 0, n);
    string s = "";
    for (int i = 0; i < n; i++) s += b[i].ToString("X2") + " ";
    return s.Trim();
  }

  static void DumpEvents(uint hMod, uint hCLL, System.Text.StringBuilder sb, int maxIter) {
    for (int k = 0; k < maxIter; k++) {
      IntPtr it = IntPtr.Zero;
      uint r = PDUGetEventItem(hMod, hCLL, out it);
      if (r != 0 || it == IntPtr.Zero) { System.Threading.Thread.Sleep(150); continue; }
      uint itype = (uint)Marshal.ReadInt32(it, 0);
      uint hcop = (uint)Marshal.ReadInt32(it, 4);
      uint ts = (uint)Marshal.ReadInt32(it, 12);
      IntPtr pd = Marshal.ReadIntPtr(it, 16);
      string info = "item type=0x" + itype.ToString("X") + " hCop=" + hcop + " ts=" + ts;
      try {
        if (itype == 0x1300 && pd != IntPtr.Zero) {
          int nbytes = Marshal.ReadInt32(pd, 36);
          IntPtr pdata = Marshal.ReadIntPtr(pd, 40);
          uint acc = (uint)Marshal.ReadInt32(pd, 12);
          uint uid = (uint)Marshal.ReadInt32(pd, 8);
          info += " RESULT acc=" + acc + " uid=" + uid + " n=" + nbytes + " data=[" + Hex(pdata, Math.Min(nbytes, 64)) + "]";
        } else if (itype == 0x1301 && pd != IntPtr.Zero) {
          info += " STATUS=0x" + ((uint)Marshal.ReadInt32(pd, 0)).ToString("X");
        } else if (itype == 0x1302 && pd != IntPtr.Zero) {
          info += " ERROR err=0x" + ((uint)Marshal.ReadInt32(pd, 0)).ToString("X") + " extra=0x" + ((uint)Marshal.ReadInt32(pd, 4)).ToString("X");
        } else if (pd != IntPtr.Zero) {
          info += " data0=0x" + ((uint)Marshal.ReadInt32(pd, 0)).ToString("X");
        }
      } catch (Exception ex) { info += " (cozumleme hata " + ex.Message + ")"; }
      sb.AppendLine("  ev " + info);
      PDUDestroyItem(it);
    }
  }

  public static string Run() {
    var sb = new System.Text.StringBuilder();
    try {
      uint r = PDUConstruct(IntPtr.Zero, IntPtr.Zero);
      sb.AppendLine("construct=" + r);
      System.Threading.Thread.Sleep(1200);
      IntPtr list = IntPtr.Zero;
      r = PDUGetModuleIds(out list);
      int num = Marshal.ReadInt32(list, 4);
      IntPtr arr = Marshal.ReadIntPtr(list, 8);
      uint hMod = 0;
      for (int i = 0; i < num; i++) {
        IntPtr p = new IntPtr(arr.ToInt32() + i * 20);
        uint mt = (uint)Marshal.ReadInt32(p, 0);
        if (mt == 531) hMod = (uint)Marshal.ReadInt32(p, 4);
      }
      sb.AppendLine("hMod=" + hMod);
      r = PDUModuleConnect(hMod); sb.AppendLine("moduleConnect=" + r);

      uint bus = 0, proto = 0, pinHi = 0, pinLo = 0;
      PDUGetObjectId(0x8022, "ISO_11898_2_DWCAN", out bus);
      PDUGetObjectId(0x8021, "ISO_15765_3_on_ISO_15765_2", out proto);
      PDUGetObjectId(0x8025, "HI", out pinHi);
      PDUGetObjectId(0x8025, "LOW", out pinLo);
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
      IntPtr fp = Marshal.AllocHGlobal(4); Marshal.Copy(fl, 0, fp, 4);
      PDU_FLAG_DATA flags = new PDU_FLAG_DATA(); flags.NumFlagBytes = 4; flags.pFlagData = fp;
      uint hCLL = 0;
      r = PDUCreateComLogicalLink(hMod, ref rsc, 0xFFFFFFFE, IntPtr.Zero, out hCLL, ref flags);
      sb.AppendLine("createCLL=" + r + " hCLL=" + hCLL);

      IntPtr cbp = Marshal.GetFunctionPointerForDelegate(_cb);
      r = PDURegisterEventCallback(hMod, hCLL, cbp);
      sb.AppendLine("registerEventCallback=" + r);

      r = PDUConnect(hMod, hCLL);
      sb.AppendLine("PDUConnect=" + r);
      System.Threading.Thread.Sleep(1500);
      DumpEvents(hMod, hCLL, sb, 40);

      // --- SENDRECV: UDS 22 F1 90 (VIN oku)
      PDU_COP_CTRL_DATA ctrl = new PDU_COP_CTRL_DATA();
      ctrl.Time = 0; ctrl.NumSendCycles = 1; ctrl.NumReceiveCycles = 1; ctrl.TempParamUpdate = 0;
      ctrl.TxFlag.NumFlagBytes = 0; ctrl.TxFlag.pFlagData = IntPtr.Zero;
      PDU_EXP_RESP_DATA[] exp = new PDU_EXP_RESP_DATA[2];
      byte[] mask1 = { 0xFF, 0xFF, 0xFF }; byte[] pat1 = { 0x62, 0xF1, 0x90 };
      IntPtr m1 = Marshal.AllocHGlobal(3); Marshal.Copy(mask1, 0, m1, 3);
      IntPtr p1 = Marshal.AllocHGlobal(3); Marshal.Copy(pat1, 0, p1, 3);
      exp[0].ResponseType = 0; exp[0].AcceptanceId = 1; exp[0].NumMaskPatternBytes = 3; exp[0].pMaskData = m1; exp[0].pPatternData = p1; exp[0].NumUniqueRespIds = 0; exp[0].pUniqueRespIds = IntPtr.Zero;
      byte[] mask2 = { 0xFF }; byte[] pat2 = { 0x7F };
      IntPtr m2 = Marshal.AllocHGlobal(1); Marshal.Copy(mask2, 0, m2, 1);
      IntPtr p2 = Marshal.AllocHGlobal(1); Marshal.Copy(pat2, 0, p2, 1);
      exp[1].ResponseType = 1; exp[1].AcceptanceId = 2; exp[1].NumMaskPatternBytes = 1; exp[1].pMaskData = m2; exp[1].pPatternData = p2; exp[1].NumUniqueRespIds = 0; exp[1].pUniqueRespIds = IntPtr.Zero;
      int esz = Marshal.SizeOf(typeof(PDU_EXP_RESP_DATA));
      IntPtr ep = Marshal.AllocHGlobal(esz * 2);
      for (int i = 0; i < 2; i++) Marshal.StructureToPtr(exp[i], new IntPtr(ep.ToInt32() + i * esz), false);
      ctrl.NumPossibleExpectedResponses = 2; ctrl.pExpectedResponseArray = ep;

      byte[] cop = new byte[] { 0x22, 0xF1, 0x90 };
      uint hCoP = 0;
      var sw = System.Diagnostics.Stopwatch.StartNew();
      r = PDUStartComPrimitive(hMod, hCLL, 0x8004, (uint)cop.Length, cop, ref ctrl, IntPtr.Zero, out hCoP);
      sb.AppendLine("startComPrimitive(SENDRECV)=" + r + " hCoP=" + hCoP);
      System.Threading.Thread.Sleep(1500);
      DumpEvents(hMod, hCLL, sb, 80);   // ~12 sn
      sb.AppendLine("(olay sayaci=" + evtCount + ")");

      sb.AppendLine("PDUDisconnect=" + PDUDisconnect(hMod, hCLL));
      sb.AppendLine("destroyCLL=" + PDUDestroyComLogicalLink(hMod, hCLL));
      sb.AppendLine("moduleDisconnect=" + PDUModuleDisconnect(hMod));
      sb.AppendLine("destruct=" + PDUDestruct());
    } catch (Exception ex) { sb.AppendLine("EX " + ex.ToString()); }
    return sb.ToString();
  }
}
"@
Add-Type -TypeDefinition $src
"--- D-PDU: SENDRECV 22 F1 90 (VIN) ---"
[PduH2]::Run()
